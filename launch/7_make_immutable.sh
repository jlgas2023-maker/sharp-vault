#!/bin/bash
# Step 7, last: remove the upgrade authority so the vault program can never be changed
# by anyone. After it, a bug can never be fixed and nothing can be added. There is no
# undo. The verified-build record (step 2b) must be written first: it has to be signed
# by the upgrade authority, which no longer exists after this step.
source "$(dirname "$0")/common.sh"
verified_build
# Whatever else is true, the code that is about to become permanent must be the
# recorded build, byte for byte.
onchain_matches_build
AUTH=$(program_authority)
if [ "$AUTH" = none ]; then echo "the program is already immutable, and it is the recorded verified build"; exit 0; fi
[ "$AUTH" = "$(payer_address)" ] || die "the upgrade authority is $AUTH, not your wallet"
if [ -z "${SKIP_VERIFY_CHECK:-}" ]; then
  # Into a file first, not a pipe into `grep -q`: grep stops reading at the first match,
  # solana-verify then dies on the closed pipe, and with pipefail that reads as "no record".
  solana-verify get-program-pda -u "$RPC" --program-id "$PROGRAM_ID" --signer "$(payer_address)" >"$TMP/pda" 2>/dev/null && grep -q "$VERIFIED_COMMIT" "$TMP/pda" \
    || die "the verified-build record is not on chain yet. Run ./launch/2b_verify.sh first (or set SKIP_VERIFY_CHECK=1 to give the record up for good)."
fi
echo "IRREVERSIBLE: after this nobody, including you, can change or fix the vault program."
echo "on chain: hash $VERIFIED_HASH (the recorded verified build, source commit $VERIFIED_COMMIT)"
solana program show "$PROGRAM_ID" -u "$RPC"
read -r -p "This is permanent. Type MAKE IMMUTABLE to send: " ok; [ "$ok" = "MAKE IMMUTABLE" ] || die "not sent"
solana program set-upgrade-authority "$PROGRAM_ID" --final -u "$RPC" -k "$PAYER"
[ "$(program_authority)" = none ] || die "the program still has an upgrade authority"
onchain_matches_build
echo "Step 7 done. The program is immutable."
