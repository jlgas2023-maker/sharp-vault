#!/bin/bash
# Runs crank.sh again and again so nobody has to sit and retype it.
# Each pass sends whatever swaps the program allows right now; the program's own
# limits (price floors, 0.25% of the pool per swap, the wait between pool swaps) still
# apply. It only ever spends the throwaway crank key's SOL on transaction fees.
# Usage: ./launch/crank_loop.sh [passes, default 120] [seconds between, default 75]
# Stop any time with Ctrl-C.
cd "$(dirname "$0")/.."
PASSES=${1:-120}; WAIT=${2:-75}
for n in $(seq 1 "$PASSES"); do
  echo "== pass $n of $PASSES, $(date '+%H:%M:%S')"
  AUTO_YES=1 ./launch/crank.sh 2>&1 | grep -E "^(slot|sent|STOP|BURNED|LP_LIQUIDITY|SPENDABLE|OWED|pool liquidity)" || true
  sleep "$WAIT"
done
