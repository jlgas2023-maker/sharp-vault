#!/bin/bash
# Step 4: ONE transaction that
#   - creates the SHARP/SOL pool on Meteora DAMM v2 and seeds it from your wallet
#     (full range, fee collected in SOL only, opening fee stepping down to the base fee),
#   - locks the liquidity position FOR GOOD: the seed SOL and SHARP can never be taken
#     out again by anyone, including you,
#   - hands the position's NFT to the vault program's pool-liquidity address, so the
#     position's fees can only ever go to the vault and no wallet key is needed to
#     collect them.
# All three happen together or not at all. There is no undo. About 0.03 SOL plus the
# seed. Right after it, the vault's own empty pool position is created (step 4b).
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need PROGRAMS "Run step 3 first."
ME=$(payer_address)
[ -f "$NFT_KEY" ] || solana-keygen new --no-bip39-passphrase -s -o "$NFT_KEY" >/dev/null
NFT=$(solana address -k "$NFT_KEY")
A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS" "$NFT")
POOL=$(field "$A" POOL)
INFO=$(vault_info)
[ "$(field "$INFO" POOL)" = "$POOL" ] || die "the vault expects the pool at $(field "$INFO" POOL), this script derives $POOL"
RAW=$(units "$SUPPLY" "$DECIMALS")
SHARP_IN=$(python3 -c "import sys; print(int(sys.argv[1])*int(sys.argv[2])//10000)" "$RAW" "$POOL_SHARE_BPS")
tool fee-schedule "$POOL_FEE_BPS" "$OPEN_FEE_BPS" "$OPEN_FEE_DECAY_SECONDS" >/dev/null || die "the fee settings in amounts.env are not accepted"

# Everything the finished pool must show. Used after sending, and on a re-run.
check_pool() {
  local P POS H
  P=$(pool_info "$POOL")
  [ "$(field "$P" POOL_CREATOR)" = "$ME" ] || die "the pool at $POOL was created by $(field "$P" POOL_CREATOR), not by your wallet. See 'If someone makes the pool first' in README.md."
  POS=$(chain acct "$(field "$A" POSITION)")
  [ "$POS" != MISSING ] || die "the pool at $POOL exists but your position does not: it is someone else's pool. See 'If someone makes the pool first' in README.md."
  set -- $POS; [ "$(tool position-pool "$3")" = "$POOL" ] || die "your position is not in this pool"
  POS=$(tool position "$3"); echo "$POS"
  [ "$(field "$POS" UNLOCKED)" = 0 ] && [ "$(field "$POS" VESTED)" = 0 ] && [ "$(field "$POS" LOCKED)" = "$(field "$P" POOL_LIQUIDITY)" ] || die "the position is not all of the pool, locked for good"
  [ "$(field "$P" POOL_LOCKED_LIQUIDITY)" = "$(field "$P" POOL_LIQUIDITY)" ] || die "not all of the pool's liquidity is locked"
  [ "$(field "$P" POOL_COLLECT_FEE_MODE)" = 1 ] || die "the pool does not collect its fee in SOL only"
  [ "$(field "$P" POOL_STATUS)" = 0 ] || die "the pool is not enabled"
  [ "$(field "$P" POOL_FEE_FINAL_BPS_X100)" = "$((POOL_FEE_BPS * 100))" ] || die "the pool's lasting fee is not $POOL_FEE_BPS/10000"
  [ "$(field "$P" POOL_FEE_OPEN_BPS_X100)" = "$((OPEN_FEE_BPS * 100))" ] || die "the pool's opening fee is not $OPEN_FEE_BPS/10000"
  H=$(chain acct "$(field "$A" HANDED_NFT_ACCOUNT)"); [ "$H" != MISSING ] || die "the position NFT was not handed over"
  set -- $H; [ "$(tool owner-of "$3")" = "$(field "$A" LP)" ] || die "the position NFT is not held by the pool-liquidity address"
  [ "$(chain token-balance "$(field "$A" HANDED_NFT_ACCOUNT)")" = 1 ] || die "the position NFT is not in the pool-liquidity address's account"
  echo "fee now: $(field "$P" POOL_FEE_NOW_BPS_X100)/1000000, lasting fee $(field "$P" POOL_FEE_FINAL_BPS_X100)/1000000, Meteora's share of every fee $(field "$P" POOL_PROTOCOL_FEE_PERCENT)%"
  echo "PASS pool created by your wallet, all liquidity locked for good, position NFT held by $(field "$A" LP)"
}
finish() {
  [ "${NFT_MINT:-}" = "$NFT" ] || save NFT_MINT "$NFT"
  echo "left loose in your wallet: $(chain token-balance "$(tool ata "$ME" "$SHARP_MINT" "$TOKEN_PROGRAM")") SHARP units"
  echo "Step 4 done. Pool = $POOL"
  # Straight on to the vault's own position, no stop in between.
  # common.sh has moved to the repo root, so "$(dirname "$0")" no longer points at launch/
  # when this was started as ./4_pool.sh (go.sh does that).
  AUTO_YES=1 launch/4b_lp_position.sh
  exit 0
}
if [ "$(chain acct "$POOL")" != MISSING ]; then
  echo "a SHARP/SOL pool exists at $POOL, checking whether it is yours and complete"
  check_pool; finish
fi

resolve_seed 50000000   # 0.05 SOL covers this step and step 4b
LAMPORTS="$SEED_LAMPORTS"; SEED_SHOW=$(sol "$LAMPORTS")
BAL=$(chain balance "$ME")
HELD=$(chain token-balance "$(tool ata "$ME" "$SHARP_MINT" "$TOKEN_PROGRAM")")
[ "$HELD" -ge "$SHARP_IN" ] || die "your wallet holds $HELD SHARP units, the seed needs $SHARP_IN"
[ "$BAL" -ge $((LAMPORTS + 50000000)) ] || die "your wallet holds $(sol "$BAL") SOL and needs $SEED_SHOW SOL plus about 0.05 for rent and fees"
[ "$(chain acct "$(tool ata "$ME" "$WSOL" "$TOKEN_PROGRAM")")" = MISSING ] || echo "NOTE: your wallet has a wrapped SOL account. This step closes it; whatever it holds comes back to your wallet as plain SOL."
echo "pool:     $POOL"
echo "seed:     $SHARP_IN SHARP units ($((POOL_SHARE_BPS / 100))% of supply) + $SEED_SHOW SOL"
echo "wallet:   $(sol "$BAL") SOL now, about $(sol $((BAL - LAMPORTS - 40000000))) SOL left after this step"
echo "fee:      $OPEN_FEE_BPS/10000 per trade when the pool opens, stepping down to $POOL_FEE_BPS/10000 over $OPEN_FEE_DECAY_SECONDS seconds, then $POOL_FEE_BPS/10000."
echo "          Collected in SOL. Of every fee Meteora keeps 20%, the locked position gets 80%, which goes to the vault."
echo "lock:     the whole position, for good, in the same transaction"
echo "NFT:      handed to $(field "$A" LP) (the vault program's pool-liquidity address) in the same transaction"
echo "kept in your wallet after this: $((HELD - SHARP_IN)) SHARP units"
read -r -p "This creates the pool and locks the seed permanently. Type LOCK FOREVER to send: " ok; [ "$ok" = "LOCK FOREVER" ] || die "not sent"
[ -z "${SEED_IS_NEW:-}" ] || save AUTO_SEED_LAMPORTS "$SEED_LAMPORTS"
TX=$(tool pool "$PAYER" "$NFT_KEY" "$(chain blockhash)" "$SHARP_MINT" "$SHARP_IN" "$LAMPORTS" "$POOL_FEE_BPS" "$OPEN_FEE_BPS" "$OPEN_FEE_DECAY_SECONDS")
# Written down before sending, so a re-run can tell this transaction from anyone else's pool.
[ "${NFT_MINT:-}" = "$NFT" ] || save NFT_MINT "$NFT"; NFT_MINT="$NFT"
save POOL_TX "$(chain sig "$TX")"
chain send "$TX"
IN_A=$(chain token-balance "$(field "$A" POOL_SHARP_VAULT)"); IN_B=$(chain token-balance "$(field "$A" POOL_SOL_VAULT)")
echo "in the pool: $IN_A SHARP units, $IN_B lamports"
[ "$IN_A" -ge $((SHARP_IN - SHARP_IN / 1000000 - 1)) ] && [ "$IN_B" -ge $((LAMPORTS - 10000)) ] || die "pool balances do not match the seed"
check_pool; finish
