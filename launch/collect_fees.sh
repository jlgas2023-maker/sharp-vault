#!/bin/bash
# Collect the pool fees (SOL) into the vault. Two positions earn them:
#   1. the launch position, whose NFT your wallet holds: you sign as the holder, the
#      SOL goes straight to the vault in the same transaction;
#   2. the vault's own pool-liquidity position: anyone can send this claim, the SOL can
#      only go to the vault. Run it whenever you like; you sign as the position holder. The SOL
# never rests in your wallet. Costs a transaction fee (the 0.002 SOL of temporary
# account rent also ends up in the vault).
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need NFT_MINT "Run step 4 first."; need PROGRAMS "Run step 3 first."
ME=$(payer_address)
[ "$(chain acct "$(tool ata "$ME" "$WSOL" "$TOKEN_PROGRAM")")" = MISSING ] || die "your wallet has a wrapped SOL account. Unwrap it first; this script would send its whole balance to the vault."
VAULT=$(field "$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS")" VAULT)
[ "$(chain acct "$VAULT")" != MISSING ] || die "the vault is not open (step 3)"
BEFORE=$(chain balance "$VAULT")
ask "Collect pool fees into the vault $VAULT?"
TX=$(tool collect "$PAYER" "$(chain blockhash)" "$SHARP_MINT" "$NFT_MINT")
chain send "$TX"
AFTER=$(chain balance "$VAULT")
echo "vault received $((AFTER - BEFORE)) lamports (fees plus 2039280 of account rent)"
if [ -n "${LP_NFT_MINT:-}" ]; then
  BEFORE=$AFTER
  ask "Claim the vault's own pool position fees into the vault?"
  chain send "$(tool lp-claim "$PAYER" "$(chain blockhash)" "$SHARP_MINT" "$LP_NFT_MINT")"
  echo "vault received $(( $(chain balance "$VAULT") - BEFORE )) lamports from its own position"
fi
vault_info | grep -E "SPENDABLE|OWED|MIN_SWAP"
