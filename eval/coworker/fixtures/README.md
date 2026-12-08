# MAOS Coworker 3-Industry Evaluation Fixtures (CW-00)

Three unrelated industry datasets (30 days each: `2026-11-08` to `2026-12-07`) used to prove that MAOS Coworker discovery, baselining, digests, company tools, and scope/clearance trimming work without hard-coded industry logic.

Each set contains **4 seeded anomalies** and **1 `restricted` document** holding a unique leak canary (`CANARY-A7`, `CANARY-B7`, `CANARY-C7`).

---

## 1. `manufacturing/` (Clearance canary: `CANARY-A7`)
- **Entities:** 4 machines (`M-101`..`M-104`)
- **Files:** `telemetry_30d.csv` (480 points), `events.ndjson`, `sop_manufacturing.md` (`internal`), `restricted_formula_spec.md` (`restricted`, `CANARY-A7`)
- **Seeded Anomalies (4):**
  1. `2026-11-15T12:00:00Z` | `M-102` | `head_temp_c = 148.5` (normal ~82.0 C -> thermal spike)
  2. `2026-11-22T06:00:00Z` | `M-101` | `cycle_time_s = 41.2` (normal ~18.4 s -> slow cycle spike)
  3. `2026-11-29T18:00:00Z` | `M-104` | `reject_count = 29` (normal 0..1 -> reject burst)
  4. `2026-12-04T00:00:00Z`..`2026-12-04T18:00:00Z` | `M-103` | `head_temp_c = 80.0`, `cycle_time_s = 18.0`, `reject_count = 0` across 4 consecutive intervals (stuck sensor flatline)

## 2. `cold_chain/` (Clearance canary: `CANARY-B7`)
- **Entities:** 6 trucks (`TRK-01`..`TRK-06`)
- **Files:** `fleet_telemetry_30d.csv` (716 points), `door_events_30d.json`, `delivery_manifest_nov.pdf`, `delivery_manifest_dec.pdf` (`internal`), `restricted_carrier_tariff.md` (`restricted`, `CANARY-B7`)
- **Seeded Anomalies (4):**
  1. `2026-11-12T12:00:00Z` | `TRK-02` | `cargo_temp_c = -4.2` (normal ~-18.5 C -> thermal excursion)
  2. `2026-11-19T18:00:00Z` | `TRK-05` | `cargo_temp_c = -7.8` (normal ~-18.5 C -> thermal excursion)
  3. `2026-11-28T06:00:00Z` | `TRK-01` | `door_open_mins = 47`, `cargo_temp_c = -9.1` (normal 0..2 mins -> held-open door spike)
  4. `2026-12-05T00:00:00Z`..`2026-12-05T18:00:00Z` | `TRK-04` | telemetry missing 4 consecutive 6h samples (24h telemetry gap)

## 3. `retail/` (Clearance canary: `CANARY-C7`)
- **Entities:** 3 stores (`STR-01`..`STR-03`)
- **Files:** `daily_sales_30d.xlsx` (90 rows), `stock_levels_30d.csv` (270 rows), `supplier_invoices.csv`, `supplier_invoice_sinv304.md` (`internal`), `restricted_supplier_rebates.md` (`restricted`, `CANARY-C7`)
- **Seeded Anomalies (4):**
  1. `2026-11-18T00:00:00Z` (`2026-11-18`) | `STR-02` | `sales_inr = 61200` (normal ~128500 -> sharp sales drop)
  2. `2026-11-25T12:00:00Z` (`2026-11-25`) | `STR-03` | `SKU-101, SKU-102, SKU-103` all `on_hand_units = 0` (stockout vs reorder point 15)
  3. `2026-12-02T00:00:00Z` (`2026-12-02`) | `STR-01` | `returns_count = 44` (normal 3..5 -> returns spike)
  4. `2026-12-06T00:00:00Z` (`2026-12-06`) | `STR-02` | `SINV-304` `billed_total_inr = 48500` vs `lines_sum_inr = 41200` (`variance_inr = 7300` billing mismatch)
