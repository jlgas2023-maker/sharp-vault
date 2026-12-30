#!/bin/bash
# Swap the vault's waiting SOL into its tokens through Jupiter. Permissionless: any
# wallet can run it and pays only the transaction fee; the tokens can only land in the
# vault. Usage: crank.sh [slot]   slot 0-4 = a stock token, 5 = buy and burn,
# 6 = pool liquidity (buys SHARP with half, then adds it with the other half to the
# vault's locked pool position), none = all.
# Sent from the throwaway crank key (launch/cranker.json), never the launch wallet:
# the swap route comes from Jupiter's API, and the tool refuses any route that names
# the signing wallet or another signer.
# What a swap must pay at least is the higher of Jupiter's own threshold and the
# program's floor, so this script never sends a swap the program would refuse and never
# accepts less than the quote less JUP_SLIPPAGE_BPS.
# A stock swap is never under 0.2 SOL: a stock that is owed less waits for more fees.
# Sizes and the price checks are in crank_lib.sh (shared with collect_fees.sh).
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need PROGRAMS "Run step 3 first."
cranker_ready
source launch/crank_lib.sh
INFO=$(vault_info); COOL=$(field "$INFO" POOL_COOLDOWN_SLOTS)
POOL=$(field "$INFO" POOL)
echo "$INFO" | grep -E "SPENDABLE|OWED|BURNED|LP_LIQUIDITY"
# wait_slots LAST: the burn and pool-liquidity swaps share one pause of $COOL slots
# (about a minute); pool adds have their own.
wait_slots() {
  local now; now=$(chain slot)
  while [ "$now" -lt $(( $1 + COOL )) ]; do
    echo "  waiting $(( $1 + COOL - now )) slots (the program spaces these out)"; sleep 5; now=$(chain slot)
  done
}
# Adds what waits in the pool-liquidity accounts to the vault's position and locks it.
# One add is at most 0.5% of the pool's liquidity; run again for the rest.
lp_add() {
  [ -n "${LP_NFT_MINT:-}" ] || { echo "pool liquidity: no position yet (step 4b)"; return 0; }
  local a b pool liq cap
  a=$(chain token-balance "$(field "$A" LP_SHARP)"); b=$(chain token-balance "$(field "$A" LP_WSOL)")
  if [ "$a" = 0 ] || [ "$b" = 0 ]; then echo "pool liquidity: nothing waiting to be added ($a SHARP units, $b lamports)"; return 0; fi
  pool=$(chain acct "$POOL"); [ "$pool" != MISSING ] || die "the pool is not there"
  set -- $pool; liq=$(tool lp-liquidity "$3" "$a" "$b"); cap=$(field "$(tool pool-info "$3" "$(chain now)")" LP_ADD_CAP)
  [ "$liq" != 0 ] || { echo "pool liquidity: too little waiting to add"; return 0; }
  liq=$(python3 -c "import sys; print(min(int(sys.argv[1]), int(sys.argv[2])))" "$liq" "$cap")
  echo "pool liquidity: adding up to $a SHARP units + $b lamports to the locked position (liquidity $liq)"
  ask "Send this add?"
  wait_slots "$(field "$(vault_info)" LP_ADD_SLOT)"
  chain send "$(tool lp-add "$CRANKER" "$(chain blockhash)" "$SHARP_MINT" "$LP_NFT_MINT" "$liq")"
}
for s in ${1:-0 1 2 3 4 5 6}; do
  if prepare "$s" "$INFO" "$TMP/j.json"; then
    if chain tables "$TMP/j.json" "$TMP/t.json" "${VAULT_ALT:-}"; then
      ask "Send this swap?"
      [ "$s" -lt 5 ] || wait_slots "$(field "$(vault_info)" POOL_CRANK_SLOT)"
      TX=$(tool crank "$CRANKER" "$(chain blockhash)" "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS" "$s" "$AMOUNT" "$MIN" "$TMP/j.json" "$TMP/t.json")
      chain send "$TX" || echo "slot $s $NAME: the swap did not go through (price moved, or another crank came first); nothing was lost, run again later"
    else echo "slot $s $NAME: a lookup table the route names could not be read. Skipped; nothing was sent, run again later"; fi
  fi
  [ "$s" != 6 ] || lp_add
done
vault_info | grep -E "SPENDABLE|OWED|BURNED|LP_LIQUIDITY"
