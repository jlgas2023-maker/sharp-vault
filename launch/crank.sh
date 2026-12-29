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
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need PROGRAMS "Run step 3 first."
cranker_ready
A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS"); VAULT=$(field "$A" VAULT)
IFS=, read -ra MINTS <<< "$LEG_MINTS"; IFS=, read -ra NAMES <<< "$LEG_NAMES"
INFO=$(vault_info); MIN_SWAP=$(field "$INFO" MIN_SWAP); MIN_POOL_SWAP=$(field "$INFO" MIN_POOL_SWAP); COOL=$(field "$INFO" POOL_COOLDOWN_SLOTS)
POOL=$(field "$INFO" POOL)
echo "$INFO" | grep -E "SPENDABLE|OWED|BURNED|LP_LIQUIDITY"
max() { python3 -c "import sys; print(max(int(sys.argv[1]), int(sys.argv[2])))" "$1" "$2"; }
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
  OWED=$(field "$INFO" "OWED$s")
  NEED=$MIN_SWAP
  if [ "$s" = 5 ]; then NAME="SHARP (buy and burn)"; OUT_MINT="$SHARP_MINT"; DEST=$(field "$A" VAULT_SHARP); NEED=$MIN_POOL_SWAP
  elif [ "$s" = 6 ]; then NAME="SHARP (pool liquidity)"; OUT_MINT="$SHARP_MINT"; DEST=$(field "$A" LP_SHARP); NEED=$((MIN_POOL_SWAP * 2))
  else NAME="${NAMES[$s]}"; OUT_MINT="${MINTS[$s]}"; DEST=$(field "$A" "VAULT_LEG$s"); fi
  if [ "$OWED" -lt "$NEED" ]; then
    echo "slot $s $NAME: $OWED lamports waiting, under the $NEED minimum, skipped"
    [ "$s" != 6 ] || lp_add
    continue
  fi
  # Slot 6 swaps half; the program sets the other half aside to go into the pool with it.
  AMOUNT=$OWED; [ "$s" != 6 ] || AMOUNT=$((OWED / 2)); [ -z "${MAX_LAMPORTS:-}" ] || [ "$AMOUNT" -le "$MAX_LAMPORTS" ] || AMOUNT=$MAX_LAMPORTS
  if [ "$s" -ge 5 ]; then
    # Priced off the SHARP/SOL pool itself: at most 0.25% of the pool's SOL per swap,
    # and no worse than 1.5% under the pool's price.
    PI=$(pool_info "$POOL"); CAP=$(field "$PI" POOL_CRANK_CAP); FLOOR=$(field "$PI" POOL_FLOOR_RATE)
    [ "$AMOUNT" -le "$CAP" ] || { echo "slot $s $NAME: $AMOUNT lamports waiting, this swap takes $CAP (0.25% of the pool's SOL); run again for the rest"; AMOUNT=$CAP; }
    if [ "$AMOUNT" -lt "$MIN_POOL_SWAP" ]; then echo "slot $s $NAME: the pool is too small for a swap right now, skipped"; continue; fi
    if [ "$(field "$PI" POOL_FEE_NOW_BPS_X100)" -gt 12500 ]; then
      echo "slot $s $NAME: the pool fee is $(field "$PI" POOL_FEE_NOW_BPS_X100)/1000000 right now, above what the program's floor allows (the opening fee has not stepped down yet, or the fee was raised). Waiting; the SOL stays in the vault."
      [ "$s" != 6 ] || lp_add
      continue
    fi
    read -r OUT MIN IMPACT ROUTE <<< "$(chain quote "$WSOL" "$OUT_MINT" "$AMOUNT" "$TMP/q.json")"
  else
    FLOOR=$(field "$INFO" "FLOOR_RATE$s")
    # Smaller swaps until the price impact is under MAX_IMPACT_PCT.
    while :; do
      read -r OUT MIN IMPACT ROUTE <<< "$(chain quote "$WSOL" "$OUT_MINT" "$AMOUNT" "$TMP/q.json")"
      python3 -c "import sys; sys.exit(0 if abs(float(sys.argv[1]))*100 <= float(sys.argv[2]) else 1)" "$IMPACT" "${MAX_IMPACT_PCT:-0.5}" && break
      [ $((AMOUNT / 2)) -ge "$MIN_SWAP" ] || { echo "slot $s $NAME: even $AMOUNT lamports moves the price $IMPACT; skipped"; AMOUNT=0; break; }
      AMOUNT=$((AMOUNT / 2))
    done
    [ "$AMOUNT" != 0 ] || continue
  fi
  FLOOR_MIN=$(tool min-out "$FLOOR" "$AMOUNT")
  if [ "$OUT" -lt "$FLOOR_MIN" ]; then
    echo "slot $s $NAME: the quote ($OUT units for $AMOUNT lamports) is under the program's floor ($FLOOR_MIN). Not sent; the SOL stays in the vault and the slot waits."
    [ "$s" != 6 ] || lp_add
    continue
  fi
  MIN=$(max "$MIN" "$FLOOR_MIN")
  chain swap-ix "$TMP/q.json" "$VAULT" "$DEST" "$TMP/j.json"
  chain tables "$TMP/j.json" "$TMP/t.json" "${VAULT_ALT:-}"
  echo "slot $s $NAME: $AMOUNT lamports -> about $OUT units (at least $MIN; the program's floor is $FLOOR_MIN) via $ROUTE, impact $IMPACT"
  ask "Send this swap?"
  [ "$s" -lt 5 ] || wait_slots "$(field "$(vault_info)" POOL_CRANK_SLOT)"
  TX=$(tool crank "$CRANKER" "$(chain blockhash)" "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS" "$s" "$AMOUNT" "$MIN" "$TMP/j.json" "$TMP/t.json")
  chain send "$TX" || echo "slot $s $NAME: the swap did not go through (price moved, or another crank came first); nothing was lost, run again later"
  [ "$s" != 6 ] || lp_add
done
vault_info | grep -E "SPENDABLE|OWED|BURNED|LP_LIQUIDITY"
