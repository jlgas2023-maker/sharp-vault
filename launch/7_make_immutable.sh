#!/bin/bash
# Step 7, last: remove the upgrade authority so the vault program can never be changed
# by anyone. Do this only after a live crank and a live redeem have both worked: after
# it, a bug can never be fixed. There is no undo.
source "$(dirname "$0")/common.sh"
solana program show "$PROGRAM_ID" -u "$RPC"
read -r -p "This is permanent. Type MAKE IMMUTABLE to send: " ok; [ "$ok" = "MAKE IMMUTABLE" ] || die "not sent"
solana program set-upgrade-authority "$PROGRAM_ID" --final -u "$RPC" -k "$PAYER"
solana program show "$PROGRAM_ID" -u "$RPC" | grep -q "Authority: none" || die "the program still has an upgrade authority"
echo "Step 7 done. The program is immutable."
