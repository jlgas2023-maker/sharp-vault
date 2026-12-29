#!/bin/bash
# Step 7, last: remove the upgrade authority so the vault program can never be changed
# by anyone. After it, a bug can never be fixed and nothing can be added. There is no
# undo. The verified-build record (step 2b) must be written first: it has to be signed
# by the upgrade authority, which no longer exists after this step.
source "$(dirname "$0")/common.sh"
if solana program show "$PROGRAM_ID" -u "$RPC" | grep -q "Authority: none"; then echo "the program is already immutable"; exit 0; fi
if [ -z "${SKIP_VERIFY_CHECK:-}" ]; then
  source launch/verified-build.env
  solana-verify get-program-pda -u "$RPC" --program-id "$PROGRAM_ID" --signer "$(payer_address)" 2>/dev/null | grep -q "$VERIFIED_COMMIT" \
    || die "the verified-build record is not on chain yet. Run ./launch/2b_verify.sh first (or set SKIP_VERIFY_CHECK=1 to give the record up for good)."
fi
echo "IRREVERSIBLE: after this nobody, including you, can change or fix the vault program."
solana program show "$PROGRAM_ID" -u "$RPC"
read -r -p "This is permanent. Type MAKE IMMUTABLE to send: " ok; [ "$ok" = "MAKE IMMUTABLE" ] || die "not sent"
solana program set-upgrade-authority "$PROGRAM_ID" --final -u "$RPC" -k "$PAYER"
solana program show "$PROGRAM_ID" -u "$RPC" | grep -q "Authority: none" || die "the program still has an upgrade authority"
echo "Step 7 done. The program is immutable."
