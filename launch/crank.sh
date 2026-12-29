#!/bin/bash
# Swap the vault's waiting SOL into its tokens through Jupiter. Permissionless: any
# wallet can run it and pays only the transaction fee; the tokens can only land in the
# vault. Usage: crank.sh [slot]   slot 0-4 = a stock token, 5 = buy and burn, none = all.
# CRANKER=<keypair file> picks the signing wallet (default: the launch wallet).
# Read the launch sheet's note on who should run this before you do.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need PROGRAMS "Run step 3 first."
CRANKER="${CRANKER:-$PAYER}"
A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS"); VAULT=$(field "$A" VAULT)
IFS=, read -ra MINTS <<< "$LEG_MINTS"; IFS=, read -ra NAMES <<< "$LEG_NAMES"
INFO=$(vault_info); MIN_SWAP=$(field "$INFO" MIN_SWAP)
echo "$INFO" | grep -E "SPENDABLE|OWED|BURNED"
for s in ${1:-0 1 2 3 4 5}; do
  OWED=$(field "$INFO" "OWED$s")
  if [ "$s" = 5 ]; then NAME="SHARP (buy and burn)"; OUT_MINT="$SHARP_MINT"; DEST=$(field "$A" VAULT_SHARP)
  else NAME="${NAMES[$s]}"; OUT_MINT="${MINTS[$s]}"; DEST=$(field "$A" "VAULT_LEG$s"); fi
  if [ "$OWED" -lt "$MIN_SWAP" ]; then echo "slot $s $NAME: $OWED lamports waiting, under the $MIN_SWAP minimum, skipped"; continue; fi
  AMOUNT=$OWED; [ -z "${MAX_LAMPORTS:-}" ] || [ "$AMOUNT" -le "$MAX_LAMPORTS" ] || AMOUNT=$MAX_LAMPORTS
  read -r OUT MIN IMPACT ROUTE <<< "$(chain quote "$WSOL" "$OUT_MINT" "$AMOUNT" "$TMP/q.json")"
  chain swap-ix "$TMP/q.json" "$VAULT" "$DEST" "$TMP/j.json"
  chain tables "$TMP/j.json" "$TMP/t.json" "${VAULT_ALT:-}"
  echo "slot $s $NAME: $AMOUNT lamports -> about $OUT units (at least $MIN) via $ROUTE, impact $IMPACT"
  TX=$(tool crank "$CRANKER" "$(chain blockhash)" "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS" "$s" "$AMOUNT" "$MIN" "$TMP/j.json" "$TMP/t.json")
  ask "Send this swap?"
  chain send "$TX"
done
vault_info | grep -E "SPENDABLE|OWED|BURNED"
