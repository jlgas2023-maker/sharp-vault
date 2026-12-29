#!/bin/bash
# Step 1: create SHARP in ONE transaction: plain SPL token, no freeze authority,
# immutable metadata, the whole supply minted to your wallet, mint authority removed.
# Costs about 0.02 SOL. You sign with your wallet; the new mint key signs too.
source "$(dirname "$0")/common.sh"
[ -f "$SHARP_KEY" ] || solana-keygen new --no-bip39-passphrase -s -o "$SHARP_KEY" >/dev/null
MINT=$(solana address -k "$SHARP_KEY")
if [ "$(chain acct "$MINT")" != MISSING ]; then
  echo "mint $MINT already exists, checking it"
  check_token "$MINT"
  [ -n "${SHARP_MINT:-}" ] || save SHARP_MINT "$MINT"
  exit 0
fi
chain uri "$TOKEN_URI" "$TOKEN_SYMBOL" "$TOKEN_NAME"
RAW=$(units "$SUPPLY" "$DECIMALS")
echo "SHARP mint:  $MINT"
echo "name/symbol: $TOKEN_NAME / $TOKEN_SYMBOL   decimals $DECIMALS"
echo "supply:      $SUPPLY (fixed, all minted to your wallet in this transaction)"
echo "metadata:    $TOKEN_URI (permanent)"
ask "Create the token?"
TX=$(tool token "$PAYER" "$SHARP_KEY" "$(chain blockhash)" "$TOKEN_NAME" "$TOKEN_SYMBOL" "$TOKEN_URI" "$DECIMALS" "$RAW" "$(chain rent 82)")
chain send "$TX"
save SHARP_MINT "$MINT"
check_token "$MINT"
echo "Step 1 done. SHARP = $MINT"
