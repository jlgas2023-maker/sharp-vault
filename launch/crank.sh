#!/bin/bash
# Swap the vault's waiting SOL into its tokens through Jupiter. Permissionless: any
# wallet can run it and pays only the transaction fee; the tokens can only land in the
# vault. Usage: crank.sh [slot]   slot 0-4 = a stock token, 5 = buy and burn,
# 6 = pool liquidity (buys SHARP with half, then adds it with the other half to the
# vault's locked pool position), none = all.
# CRANKER=<keypair file> picks the signing wallet (default: the launch wallet).
# Read the launch sheet's note on who should run this before you do.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need PROGRAMS "Run step 3 first."
CRANKER="${CRANKER:-$PAYER}"
A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS"); VAULT=$(field "$A" VAULT)
IFS=, read -ra MINTS <<< "$LEG_MINTS"; IFS=, read -ra NAMES <<< "$LEG_NAMES"
INFO=$(vault_info); MIN_SWAP=$(field "$INFO" MIN_SWAP)
echo "$INFO" | grep -E "SPENDABLE|OWED|BURNED|LP_LIQUIDITY"
# Adds what waits in the pool-liquidity accounts to the vault's position and locks it.
# The program refuses while the pool price is away from its reference; run it again later.
lp_add() {
  [ -n "${LP_NFT_MINT:-}" ] || { echo "pool liquidity: no position yet (step 4b)"; return 0; }
  local a b pool liq
  a=$(chain token-balance "$(field "$A" LP_SHARP)"); b=$(chain token-balance "$(field "$A" LP_WSOL)")
  if [ "$a" = 0 ] || [ "$b" = 0 ]; then echo "pool liquidity: nothing waiting to be added ($a SHARP units, $b lamports)"; return 0; fi
  pool=$(chain acct "$(field "$INFO" POOL)"); [ "$pool" != MISSING ] || die "the pool is not there"
  set -- $pool; liq=$(tool lp-liquidity "$3" "$a" "$b")
  [ "$liq" != 0 ] || { echo "pool liquidity: too little waiting to add"; return 0; }
  echo "pool liquidity: adding $a SHARP units + up to $b lamports to the locked position (liquidity $liq)"
  ask "Send this add?"
  chain send "$(tool lp-add "$CRANKER" "$(chain blockhash)" "$SHARP_MINT" "$LP_NFT_MINT" "$liq")"
}
for s in ${1:-0 1 2 3 4 5 6}; do
  OWED=$(field "$INFO" "OWED$s")
  NEED=$MIN_SWAP
  if [ "$s" = 5 ]; then NAME="SHARP (buy and burn)"; OUT_MINT="$SHARP_MINT"; DEST=$(field "$A" VAULT_SHARP)
  elif [ "$s" = 6 ]; then NAME="SHARP (pool liquidity)"; OUT_MINT="$SHARP_MINT"; DEST=$(field "$A" LP_SHARP); NEED=$((MIN_SWAP * 2))
  else NAME="${NAMES[$s]}"; OUT_MINT="${MINTS[$s]}"; DEST=$(field "$A" "VAULT_LEG$s"); fi
  if [ "$OWED" -lt "$NEED" ]; then
    echo "slot $s $NAME: $OWED lamports waiting, under the $NEED minimum, skipped"
    [ "$s" != 6 ] || lp_add
    continue
  fi
  # Slot 6 swaps half; the program sets the other half aside to go into the pool with it.
  AMOUNT=$OWED; [ "$s" != 6 ] || AMOUNT=$((OWED / 2)); [ -z "${MAX_LAMPORTS:-}" ] || [ "$AMOUNT" -le "$MAX_LAMPORTS" ] || AMOUNT=$MAX_LAMPORTS
  read -r OUT MIN IMPACT ROUTE <<< "$(chain quote "$WSOL" "$OUT_MINT" "$AMOUNT" "$TMP/q.json")"
  chain swap-ix "$TMP/q.json" "$VAULT" "$DEST" "$TMP/j.json"
  chain tables "$TMP/j.json" "$TMP/t.json" "${VAULT_ALT:-}"
  echo "slot $s $NAME: $AMOUNT lamports -> about $OUT units (at least $MIN) via $ROUTE, impact $IMPACT"
  TX=$(tool crank "$CRANKER" "$(chain blockhash)" "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS" "$s" "$AMOUNT" "$MIN" "$TMP/j.json" "$TMP/t.json")
  ask "Send this swap?"
  chain send "$TX"
  [ "$s" != 6 ] || lp_add
done
vault_info | grep -E "SPENDABLE|OWED|BURNED|LP_LIQUIDITY"
