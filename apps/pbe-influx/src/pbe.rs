//! PBE login (Cognito SRP) and the three GraphQL reads this job needs.
use crate::srp::{claim_signature, Srp};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use chrono_tz::Europe::Helsinki;
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::io::Read;

const POOL_ID: &str = "eu-west-1_L8VWVNXl2";
const CLIENT_ID: &str = "7sq82g9el40ifutahb1r2citv2";
const COGNITO: &str = "https://cognito-idp.eu-west-1.amazonaws.com/";
const GRAPHQL: &str = "https://graphql.akamon.cloud/";

fn cognito(c: &Client, target: &str, body: Value) -> Result<Value, String> {
    let r = c
        .post(COGNITO)
        .header("X-Amz-Target", format!("AWSCognitoIdentityProviderService.{target}"))
        .header("Content-Type", "application/x-amz-json-1.1")
        .body(body.to_string())
        .send()
        .map_err(|_| format!("{target}_unreachable"))?;
    let status = r.status();
    let body: Value = r.json().map_err(|_| format!("{target}_bad_response"))?;
    if !status.is_success() {
        // The message can name the user; only the exception class is safe to report.
        let kind: String = body["__type"].as_str().unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric()).take(60).collect();
        return Err(format!("{target}_rejected_{}_{kind}", status.as_u16()));
    }
    Ok(body)
}

/// Sign in and return the ID token GraphQL expects as its authorization header.
pub fn login(c: &Client, username: &str, password: &str) -> Result<String, String> {
    let mut random = [0u8; 128];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut random)).map_err(|_| "no_randomness")?;
    let srp = Srp::new(&random);
    let init = cognito(c, "InitiateAuth", json!({"AuthFlow": "USER_SRP_AUTH", "ClientId": CLIENT_ID,
        "AuthParameters": {"USERNAME": username, "SRP_A": srp.srp_a_hex()}}))?;
    let p = &init["ChallengeParameters"];
    let field = |k: &str| p[k].as_str().ok_or_else(|| format!("challenge_missing_{k}"));
    let (user_id, salt, b, block) = (field("USER_ID_FOR_SRP")?, field("SALT")?, field("SRP_B")?, field("SECRET_BLOCK")?);
    let suffix = POOL_ID.split('_').nth(1).expect("pool id");
    let key = srp.password_key(suffix, user_id, password, b, salt)?;
    let timestamp = Utc::now().format("%a %b %-d %H:%M:%S UTC %Y").to_string();
    let sig = claim_signature(&key, suffix, user_id, block, &timestamp)?;
    let done = cognito(c, "RespondToAuthChallenge", json!({"ChallengeName": "PASSWORD_VERIFIER", "ClientId": CLIENT_ID,
        "ChallengeResponses": {"USERNAME": p["USERNAME"].as_str().unwrap_or(username), "PASSWORD_CLAIM_SECRET_BLOCK": block,
        "TIMESTAMP": timestamp, "PASSWORD_CLAIM_SIGNATURE": sig}}))?;
    done["AuthenticationResult"]["IdToken"].as_str().map(String::from).ok_or_else(|| "login_no_token".into())
}

pub struct Api<'a> {
    pub client: &'a Client,
    pub token: String,
}

impl Api<'_> {
    fn query(&self, op: &str, query: &str, vars: Value) -> Result<Value, String> {
        let r = self
            .client
            .post(GRAPHQL)
            .header("origin", "https://online.pbe.fi")
            .header("referer", "https://online.pbe.fi/")
            .header("x-akamon-organisation", "PORVOO")
            .header("x-akamon-product-name", "SIERRA")
            .header("x-akamon-userpool-id", POOL_ID)
            .header("authorization", &self.token)
            .json(&json!({"operationName": op, "query": query, "variables": vars}))
            .send()
            .map_err(|_| format!("{op}_unreachable"))?;
        if !r.status().is_success() {
            return Err(format!("{op}_rejected_{}", r.status().as_u16()));
        }
        let v: Value = r.json().map_err(|_| format!("{op}_bad_response"))?;
        if v.get("errors").is_some_and(|e| !e.is_null()) || !v["data"].is_object() {
            return Err(format!("{op}_graphql_error"));
        }
        Ok(v["data"].clone())
    }

    /// The single customer and metering point on the account: (tenant, customer, meter).
    pub fn meter(&self) -> Result<(String, String, String), String> {
        let d = self.query("customerships_context_Customerships", "query customerships_context_Customerships {\n  endUser { tenancies { tenantId customerIds customers { tenantId identifier givenName familyName companyName } } }\n}", json!({}))?;
        let customers: Vec<(String, String)> = d["endUser"]["tenancies"]
            .as_array().ok_or("invalid_response")?.iter()
            .flat_map(|t| t["customers"].as_array().into_iter().flatten())
            .filter_map(|c| Some((c["tenantId"].as_str()?.to_string(), c["identifier"].as_str()?.to_string())))
            .collect();
        let [(tenant, customer)] = customers.as_slice() else { return Err(format!("expected_one_customer_got_{}", customers.len())) };
        let d = self.query("mp_select_CustomerMeteringPoints", "query mp_select_CustomerMeteringPoints($tenantId: ID!, $customerIdentifier: ID!, $includeFuture: Boolean, $includePast: Boolean) {\n  customersByIdentifier(tenantId: $tenantId, customerIdentifier: $customerIdentifier) {\n    customers { identifier meteringpoints(tenantId: $tenantId, includeFuture: $includeFuture, includePast: $includePast) {\n      meteringpoints { identifier gsrnIdentifier type status address { addressViewFormShort } }\n    } }\n  }\n}",
            json!({"tenantId": tenant, "customerIdentifier": customer, "includeFuture": false, "includePast": false}))?;
        let meters: Vec<String> = d["customersByIdentifier"]["customers"].as_array().ok_or("invalid_response")?.iter()
            .filter(|c| c["identifier"] == customer.as_str())
            .flat_map(|c| c["meteringpoints"]["meteringpoints"].as_array().into_iter().flatten())
            .filter_map(|m| m["identifier"].as_str().map(String::from))
            .collect();
        let [meter] = meters.as_slice() else { return Err(format!("expected_one_meter_got_{}", meters.len())) };
        Ok((tenant.clone(), customer.clone(), meter.clone()))
    }

    /// (product id, first day, last day or open) for each grid contract period of the meter.
    pub fn products(&self, tenant: &str, customer: &str, meter: &str) -> Result<Vec<(String, NaiveDate, Option<NaiveDate>)>, String> {
        let d = self.query("contract_ctx_Contracts", "query contract_ctx_Contracts($tenantId: ID!, $customerId: ID!, $meteringPointId: ID) {\n  contracts(tenantId: $tenantId, customerId: $customerId, meteringPointId: $meteringPointId) {\n    tenantId\n    customerId\n    gridContracts(tenantId: $tenantId) {\n      meteringpointIdentifier\n      contractPeriods { productIdentifier contractPeriodStartDate contractPeriodEndDate }\n    }\n  }\n}",
            json!({"tenantId": tenant, "customerId": customer, "meteringPointId": meter}))?;
        let contracts = match &d["contracts"] { Value::Array(a) => a.clone(), o @ Value::Object(_) => vec![o.clone()], _ => return Err("no_grid_product_periods".into()) };
        let day = |v: &Value| v.as_str().and_then(|s| s.get(..10)).and_then(|s| s.parse::<NaiveDate>().ok());
        let mut out = vec![];
        for g in contracts.iter().flat_map(|c| c["gridContracts"].as_array().into_iter().flatten()).filter(|g| g["meteringpointIdentifier"] == meter) {
            for p in g["contractPeriods"].as_array().into_iter().flatten() {
                let product = p["productIdentifier"].as_str().ok_or("invalid_product_period")?.to_string();
                let start = day(&p["contractPeriodStartDate"]).ok_or("invalid_product_period")?;
                out.push((product, start, day(&p["contractPeriodEndDate"])));
            }
        }
        if out.is_empty() { Err("no_grid_product_periods".into()) } else { Ok(out) }
    }

    /// Quarter-hour data for one Helsinki calendar day (23-25 h, within PBE's one-day limit).
    pub fn day(&self, tenant: &str, customer: &str, meter: &str, product: &str, day: NaiveDate) -> Result<Value, String> {
        let local = |d: NaiveDate| -> DateTime<Utc> { Helsinki.from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("midnight")).earliest().expect("local midnight").with_timezone(&Utc) };
        let (start, end) = (local(day), local(day.succ_opt().expect("next day")));
        let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        self.query("energy_usage_GetConsumptionData", CONSUMPTION, json!({"tenantId": tenant, "productIdentifier": product,
            "customerId": customer, "meteringPointId": meter, "contractType": "Grid", "measurementType": "ActivePower",
            "period": "Hour", "periodStart": fmt(start), "periodEnd": fmt(end - chrono::Duration::milliseconds(1)),
            "includeExternalPrices": false, "resolution": "PT15M"}))
    }
}

const CONSUMPTION: &str = "query energy_usage_GetConsumptionData($tenantId: ID!, $productIdentifier: ID!, $customerId: ID!, $meteringPointId: ID!, $contractType: ContractTypeEnum!, $measurementType: MeasurementType!, $period: ConsumptionRangePeriod!, $periodStart: String!, $periodEnd: String!, $includeExternalPrices: Boolean, $resolution: ResolutionDuration!) {\n  consumption {\n    range(tenantId: $tenantId, productIdentifier: $productIdentifier, customerId: $customerId, meteringPointId: $meteringPointId, contractType: $contractType, measurementType: $measurementType, period: $period, periodStart: $periodStart, periodEnd: $periodEnd, useOnlyDailySums: true, includeExternalPrices: $includeExternalPrices) {\n      items { startTime endTime sum status unit }\n      firstAvailable\n      lastAvailable\n    }\n    sumTimeSeries(tenantId: $tenantId, customerId: $customerId, meteringPointId: $meteringPointId, contractType: $contractType, measurementType: $measurementType, resolution: $resolution, startDate: $periodStart, endDate: $periodEnd) {\n      meteringPointIdentifier\n      measurementType\n      resolution\n      timeSeriesUnit\n      sumValues { start stop value valueCount }\n    }\n  }\n}";
