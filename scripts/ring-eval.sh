#!/bin/sh
set -eu

usage() {
  echo "usage: ring-eval.sh [--filter VALUE] [--runs N] [--enforce] [--scripted] [--skip-build] [--config PATH] [--csv-path PATH] [--mailpit-bin PATH] [--keep-data]" >&2
}
filter=
runs=1
enforce=0
scripted=0
skip_build=0
config=./sovereign.toml
csv_path=./target/ring_eval_results.csv
mailpit_bin=
keep_data=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --filter|--runs|--config|--csv-path|--mailpit-bin)
      [ "$#" -ge 2 ] || { usage; exit 2; }
      key=$1 value=$2; shift 2
      case "$key" in
        --filter) filter=$value;; --runs) runs=$value;; --config) config=$value;;
        --csv-path) csv_path=$value;; --mailpit-bin) mailpit_bin=$value;;
      esac;;
    --enforce) enforce=1; shift;;
    --scripted) scripted=1; shift;;
    --skip-build) skip_build=1; shift;;
    --keep-data) keep_data=1; shift;;
    *) usage; exit 2;;
  esac
done
case "$runs" in ''|*[!0-9]*) echo "--runs must be a positive integer" >&2; exit 2;; esac
[ "$runs" -gt 0 ] || { echo "--runs must be a positive integer" >&2; exit 2; }
repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo"
if [ "$scripted" -eq 0 ] && [ ! -f "$config" ]; then echo "config not found: $config" >&2; exit 2; fi
extra_features=
if [ -z "${ORT_LIB_LOCATION:-}" ] && [ "$scripted" -eq 1 ]; then
  extra_features='--features sovereign-kb/ort-load-dynamic'
fi
if [ "$skip_build" -eq 0 ]; then cargo build -p sovereign --tests $extra_features; fi
export RING_EVAL_CONFIG=$config RING_EVAL_FILTER=$filter RING_EVAL_RUNS=$runs
export RING_EVAL_OUT=$csv_path RING_EVAL_ENFORCE=$enforce RING_EVAL_KEEP=$keep_data
if [ -n "$mailpit_bin" ]; then export RING_EVAL_MAILPIT_BIN=$mailpit_bin; fi
run_test() {
  if [ "$scripted" -eq 1 ]; then cargo test -p sovereign --test ring_eval $extra_features -- scripted --nocapture
  else cargo test -p sovereign --test ring_eval $extra_features -- live --ignored --nocapture --test-threads=1
  fi
}
if [ "$scripted" -eq 1 ]; then run_test; exit $?; fi
if [ -n "${RING_GPU_LOCK:-}" ]; then
  command -v flock >/dev/null 2>&1 || { echo "flock is required when RING_GPU_LOCK is set" >&2; exit 2; }
  flock "$RING_GPU_LOCK" sh -c 'cargo test -p sovereign --test ring_eval -- live --ignored --nocapture --test-threads=1'
else
  run_test
fi
