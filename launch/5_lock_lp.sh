#!/bin/bash
# Step 5: lock the pool position FOR GOOD. The seed SOL and SHARP can never be taken
# out again by anyone, including you. Fees stay collectable by whoever holds the
# position NFT (your wallet). There is no undo.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need NFT_MINT "Run step 4 first."
A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "${PROGRAMS:-$LEG_MINTS}" "$NFT_MINT")
set -- $(chain acct "$(field "$A" POSITION)"); POS="$3"
INFO=$(tool position "$POS"); echo "$INFO"
[ "$(field "$INFO" UNLOCKED)" != 0 ] || { echo "already locked, nothing to do"; exit 0; }
read -r -p "This is permanent. Type LOCK FOREVER to send: " ok; [ "$ok" = "LOCK FOREVER" ] || die "not sent"
TX=$(tool lock "$PAYER" "$(chain blockhash)" "$SHARP_MINT" "$NFT_MINT" "$POS")
chain send "$TX"
set -- $(chain acct "$(field "$A" POSITION)"); INFO=$(tool position "$3"); echo "$INFO"
[ "$(field "$INFO" UNLOCKED)" = 0 ] && [ "$(field "$INFO" LOCKED)" != 0 ] || die "position is not fully locked"
echo "Step 5 done. Liquidity is locked for good."
