#!/bin/bash
# Step 4b: create the vault's own, empty position in the SHARP/SOL pool. It belongs to
# the program's pool-liquidity address, not to any wallet: nobody holds a key for it.
# The LP_BPS share of fees is added to this position and locked there on every add.
# About 0.01 SOL of rent. Your wallet only pays; a fresh key signs once for the
# position's NFT mint and is never needed again. Step 4 runs this by itself.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need PROGRAMS "Run step 3 first."; need NFT_MINT "Run step 4 first."
[ "$LP_BPS" -gt 0 ] || { echo "LP_BPS is 0: no pool-liquidity position needed"; exit 0; }
[ -f "$LP_NFT_KEY" ] || solana-keygen new --no-bip39-passphrase -s -o "$LP_NFT_KEY" >/dev/null
LP_NFT=$(solana address -k "$LP_NFT_KEY")
A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS" "$LP_NFT")
P=$(chain acct "$(field "$A" POOL)"); [ "${P%% *}" = "$CP_AMM" ] || die "the pool is not there (step 4)"
if [ "$(chain acct "$(field "$A" POSITION)")" = MISSING ]; then
  echo "pool:      $(field "$A" POOL)"
  echo "position:  $(field "$A" POSITION)"
  echo "owner:     $(field "$A" LP)  (the program's pool-liquidity address)"
  ask "Create the position?"
  chain send "$(tool lp-position "$PAYER" "$LP_NFT_KEY" "$(chain blockhash)" "$SHARP_MINT")"
fi
set -- $(chain acct "$(field "$A" POSITION)"); [ "$(tool position-pool "$3")" = "$(field "$A" POOL)" ] || die "the position is not in the SHARP/SOL pool"
set -- $(chain acct "$(field "$A" POSITION_NFT_ACCOUNT)")
HOLDER=$(tool owner-of "$3")
[ "$HOLDER" = "$(field "$A" LP)" ] || die "the position NFT is held by $HOLDER, not by the pool-liquidity address"
[ "${LP_NFT_MINT:-}" = "$LP_NFT" ] || save LP_NFT_MINT "$LP_NFT"
echo "Step 4b done. Pool-liquidity position = $(field "$A" POSITION)"
