# Bird feeder camera (Raspberry Pi 3B, Fedora IoT, USB webcam)

The Pi only publishes the webcam as RTSP (`rtsp://<pi>:8554/feeder`); Frigate in the cluster detects,
and `bird-counter` writes each visit to InfluxDB.

On the Pi (podman quadlet, like the other services there):

```sh
mkdir -p /etc/mediamtx && cp mediamtx.yml /etc/mediamtx/
cp feeder-cam.container /etc/containers/systemd/
systemctl daemon-reload && systemctl start feeder-cam
firewall-cmd --permanent --add-port=8554/tcp && firewall-cmd --reload
```

Cluster side: Secret `frigate-env` (`apps/frigate/secrets.yaml`, SOPS) holds `FRIGATE_MQTT_PASSWORD`
(mosquitto user `frigate`), `FRIGATE_FEEDER_RTSP_URL` and `INFLUX_TOKEN` (read/write on bucket `birds`, org `homelab`).

Visits are InfluxDB points `bird_visit` (tags `species`, `camera`; fields `score`, `event_id`).
