#!/bin/bash
# Step 5: a check, it sends nothing. The lock and the hand-over of the position NFT
# happened inside step 4's transaction; this reads them back from chain and stops the
# launch if either is not as it should be.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need PROGRAMS "Run step 3 first."; need NFT_MINT "Run step 4 first."
A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS" "$NFT_MINT")
P=$(pool_info "$(field "$A" POOL)")
set -- $(chain acct "$(field "$A" POSITION)"); INFO=$(tool position "$3"); echo "$INFO"
[ "$(field "$INFO" UNLOCKED)" = 0 ] && [ "$(field "$INFO" VESTED)" = 0 ] && [ "$(field "$INFO" LOCKED)" != 0 ] || die "the launch position is not locked for good"
[ "$(field "$P" POOL_LOCKED_LIQUIDITY)" = "$(field "$P" POOL_LIQUIDITY)" ] || echo "NOTE: the pool holds liquidity that is not locked (someone else added their own; it is theirs to remove)."
H=$(chain acct "$(field "$A" HANDED_NFT_ACCOUNT)"); [ "$H" != MISSING ] || die "the position NFT was not handed to the pool-liquidity address"
set -- $H; [ "$(tool owner-of "$3")" = "$(field "$A" LP)" ] && [ "$(chain token-balance "$(field "$A" HANDED_NFT_ACCOUNT)")" = 1 ] || die "the position NFT is not held by the pool-liquidity address"
[ "$(chain token-balance "$(field "$A" POSITION_NFT_ACCOUNT)")" = 0 ] || die "your wallet still holds the position NFT"
echo "Step 5 done. Liquidity is locked for good and the position NFT is held by $(field "$A" LP); no wallet can collect or redirect its fees."
