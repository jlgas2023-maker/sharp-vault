#!/bin/bash
# Step 4: create the SHARP/SOL pool on Meteora DAMM v2 and seed it from your wallet,
# in one transaction: full range, flat 1% fee, fees collected in SOL only. The
# liquidity position (an NFT) lands in your wallet. About 0.03 SOL plus the seed.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."
[ -z "${NFT_MINT:-}" ] || { echo "pool already created (position $NFT_MINT)"; exit 0; }
ME=$(payer_address)
[ "$(chain acct "$(tool ata "$ME" "$WSOL" "$TOKEN_PROGRAM")")" = MISSING ] || die "your wallet has a wrapped SOL account. Unwrap it first (spl-token unwrap); this step makes and closes its own."
RAW=$(units "$SUPPLY" "$DECIMALS")
SHARP_IN=$(python3 -c "import sys; print(int(sys.argv[1])*int(sys.argv[2])//10000)" "$RAW" "$POOL_SHARE_BPS")
resolve_seed 50000000   # 0.05 SOL covers this step's rent and fees
LAMPORTS="$SEED_LAMPORTS"; SEED_SHOW=$(sol "$LAMPORTS")
BAL=$(chain balance "$ME")
HELD=$(chain token-balance "$(tool ata "$ME" "$SHARP_MINT" "$TOKEN_PROGRAM")")
[ "$HELD" -ge "$SHARP_IN" ] || die "your wallet holds $HELD SHARP units, the seed needs $SHARP_IN"
[ "$BAL" -ge $((LAMPORTS + 50000000)) ] || die "your wallet holds $(sol "$BAL") SOL and needs $SEED_SHOW SOL plus about 0.05 for rent and fees"
if [ "$SEED_SOL" = auto ]; then
  [ "$BAL" -ge $((LAMPORTS + 50000000 + $(units "$KEEP_BACK_SOL" 9))) ] || die "your wallet holds $(sol "$BAL") SOL: the seed fixed at step 3 ($SEED_SHOW SOL) plus 0.05 for this step would leave less than the $KEEP_BACK_SOL SOL kept back for later steps. Add SOL to the wallet."
fi
[ -f "$NFT_KEY" ] || solana-keygen new --no-bip39-passphrase -s -o "$NFT_KEY" >/dev/null
NFT=$(solana address -k "$NFT_KEY")
A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "${PROGRAMS:-$LEG_MINTS}" "$NFT")
POOL=$(field "$A" POOL)
[ "$(chain acct "$POOL")" = MISSING ] || die "a SHARP/SOL pool already exists at $POOL"
echo "pool:     $POOL"
echo "seed:     $SHARP_IN SHARP units ($((POOL_SHARE_BPS / 100))% of supply) + $SEED_SHOW SOL"
echo "wallet:   $(sol "$BAL") SOL now, about $(sol $((BAL - LAMPORTS - 30000000))) SOL left after this step for the later steps"
echo "fee:      $((POOL_FEE_BPS))/10000 per trade, collected in SOL. Meteora keeps 20% of it."
echo "kept in your wallet after this: $((HELD - SHARP_IN)) SHARP units"
ask "Create and seed the pool?"
[ -z "${SEED_IS_NEW:-}" ] || save AUTO_SEED_LAMPORTS "$SEED_LAMPORTS"
TX=$(tool pool "$PAYER" "$NFT_KEY" "$(chain blockhash)" "$SHARP_MINT" "$SHARP_IN" "$LAMPORTS" "$POOL_FEE_BPS")
chain send "$TX"
save NFT_MINT "$NFT"
P=$(chain acct "$POOL"); [ "${P%% *}" = "$CP_AMM" ] || die "pool account is not there"
IN_A=$(chain token-balance "$(field "$A" POOL_SHARP_VAULT)"); IN_B=$(chain token-balance "$(field "$A" POOL_SOL_VAULT)")
echo "in the pool: $IN_A SHARP units, $IN_B lamports"
[ "$IN_A" -ge $((SHARP_IN - SHARP_IN / 1000000 - 1)) ] && [ "$IN_B" -ge $((LAMPORTS - 10000)) ] || die "pool balances do not match the seed"
set -- $(chain acct "$(field "$A" POSITION)"); tool position "$3"
echo "left loose in your wallet: $(chain token-balance "$(tool ata "$ME" "$SHARP_MINT" "$TOKEN_PROGRAM")") SHARP units"
echo "Step 4 done. Pool = $POOL"
