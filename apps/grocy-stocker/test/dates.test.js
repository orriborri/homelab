import { test } from 'node:test';
import assert from 'node:assert/strict';
import { parseDates } from '../src/dates.js';

const today = new Date('2026-11-28T12:00:00Z');

test('reads dd.mm.yyyy, dd-mm-yyyy and dd/mm/yy', () => {
  assert.equal(parseDates('Parasta ennen 03.05.2027', today).best, '2027-05-03');
  assert.equal(parseDates('BEST BEFORE 03-05-2027 260803806', today).best, '2027-05-03');
  assert.equal(parseDates('EXP 15/06/27', today).best, '2027-06-15');
});

test('a month-only date means the last day of that month, leap years included', () => {
  assert.equal(parseDates('11/2027', today).best, '2027-11-30');
  assert.equal(parseDates('02.2028', today).best, '2028-02-29');
});

test('tolerates OCR slips: commas for dots, O for zero, spaces around separators', () => {
  assert.equal(parseDates('15,06,2027', today).best, '2027-06-15');
  assert.equal(parseDates('1O.O6.2027', today).best, '2027-06-10');
  assert.equal(parseDates('15 . 06 . 2027', today).best, '2027-06-15');
});

test('prefers the earliest date that is not in the past over a production date', () => {
  const found = parseDates('PAKATTU 10.05.2026  PARASTA ENNEN 10.05.2027', today);
  assert.deepEqual(found.dates, ['2026-05-10', '2027-05-10']);
  assert.equal(found.best, '2027-05-10');
});

test('falls back to the latest date when everything found is already past', () => {
  assert.equal(parseDates('01.02.2026 03.03.2026', today).best, '2026-03-03');
});

test('ignores impossible dates, far-off years, barcodes and lot numbers', () => {
  assert.equal(parseDates('31.02.2027', today).best, null);
  assert.equal(parseDates('13.13.2027', today).best, null);
  assert.equal(parseDates('01.01.2090', today).best, null);
  assert.equal(parseDates('7350028543779 L1028 260803806', today).best, null);
  assert.equal(parseDates('', today).best, null);
});

test('a month-year inside a full date is not counted twice', () => {
  assert.deepEqual(parseDates('03.05.2027', today).dates, ['2027-05-03']);
});

test('a date whose dots were lost is read only when the year has four digits', () => {
  assert.equal(parseDates('Paras ennen 10 05 2027', today).best, '2027-05-10');
  assert.equal(parseDates('qty 12 12 27', today).best, null);
});
