#!/bin/bash
# One unattended round: collect the pool fees into the vault, then keep sending the
# swaps the program allows until a pass sends nothing. Meant to be started by a timer.
# It only spends the throwaway crank key's SOL on transaction fees. The program's own
# limits (price floors, 0.25% of the pool per swap, waits) still decide what goes.
export PATH="$HOME/.local/share/solana/install/active_release/bin:$HOME/.cargo/bin:/opt/homebrew/bin:/usr/bin:/bin:$PATH"
cd "$(dirname "$0")/.."
LOCK=launch/.auto.lock
mkdir "$LOCK" 2>/dev/null || { echo "$(date '+%F %T') another round is still running"; exit 0; }
trap 'rmdir "$LOCK"' EXIT
KEEP='^(slot|sent|STOP|BURNED|LP_LIQUIDITY|SPENDABLE|OWED|pool liquidity|the claim|claim and)'
echo "== $(date '+%F %T') collect"
AUTO_YES=1 ./launch/collect_fees.sh 2>&1 | grep -E "$KEEP" || true
for n in $(seq 1 "${1:-35}"); do
  sleep 75
  OUT=$(AUTO_YES=1 ./launch/crank.sh 2>&1 | grep -E "$KEEP" || true)
  echo "-- $(date '+%T') pass $n"; echo "$OUT" | grep -E "^(sent|STOP|BURNED|LP_LIQUIDITY)" || true
  echo "$OUT" | grep -q "^sent" || break
done
