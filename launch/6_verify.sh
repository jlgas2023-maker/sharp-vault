#!/bin/bash
# Read-only: prints what a scanner or a careful buyer would check, straight from chain.
# Sends nothing. Run it any time.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."
ME=$(payer_address)
echo; echo "== token $SHARP_MINT"
ALLOW_BURNED=1 check_token "$SHARP_MINT"
echo "largest holders (token account, units):"; chain largest "$SHARP_MINT" | sed 's/^/  /'
echo "loose in the launch wallet: $(chain token-balance "$(tool ata "$ME" "$SHARP_MINT" "$TOKEN_PROGRAM")") units"
echo; echo "== vault program $PROGRAM_ID"
if [ "$(chain acct "$PROGRAM_ID")" = MISSING ]; then echo "TODO not deployed (step 2)"; else
  SHOW=$(solana program show "$PROGRAM_ID" -u "$RPC"); echo "$SHOW" | grep -E "Authority|Last Deployed|Data Length"
  if echo "$SHOW" | grep -q "Authority: none"; then echo "PASS program is immutable"; else echo "OPEN program can still be replaced by its upgrade authority (step 7 removes it)"; fi
fi
if [ -n "${PROGRAMS:-}" ]; then
  echo; echo "== vault"; A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS"); echo "VAULT=$(field "$A" VAULT)"
  vault_info | grep -vE "REF_RATE|PROGRAMS"
  IFS=, read -ra NAMES <<< "$LEG_NAMES"
  for i in 0 1 2 3 4; do echo "holds ${NAMES[$i]}: $(chain token-balance "$(field "$A" "VAULT_LEG$i")") units"; done
else echo; echo "TODO vault not open (step 3)"; fi
if [ -n "${NFT_MINT:-}" ]; then
  echo; echo "== pool"; A=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "${PROGRAMS:-$LEG_MINTS}" "$NFT_MINT"); echo "POOL=$(field "$A" POOL)"
  echo "in the pool: $(chain token-balance "$(field "$A" POOL_SHARP_VAULT)") SHARP units, $(chain token-balance "$(field "$A" POOL_SOL_VAULT)") lamports"
  set -- $(chain acct "$(field "$A" POSITION)"); INFO=$(tool position "$3"); echo "$INFO"
  if [ "$(field "$INFO" UNLOCKED)" = 0 ] && [ "$(field "$INFO" VESTED)" = 0 ]; then echo "PASS liquidity permanently locked"; else echo "OPEN liquidity is not locked (step 5)"; fi
  set -- $(chain acct "$(field "$A" POSITION_NFT_ACCOUNT)")
  echo "position NFT held by: $(tool owner-of "$3") (fees can be collected only by this wallet)"
  if [ -n "${LP_NFT_MINT:-}" ]; then
    echo; echo "== the vault's own pool position (LP_BPS share of fees, locked on every add)"
    L=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS" "$LP_NFT_MINT")
    echo "LP=$(field "$L" LP)"
    echo "waiting to be added: $(chain token-balance "$(field "$L" LP_SHARP)") SHARP units, $(chain token-balance "$(field "$L" LP_WSOL)") lamports"
    set -- $(chain acct "$(field "$L" POSITION)"); INFO=$(tool position "$3"); echo "$INFO"
    if [ "$(field "$INFO" UNLOCKED)" = 0 ] && [ "$(field "$INFO" VESTED)" = 0 ]; then echo "PASS nothing in it can be withdrawn"; else echo "FAIL the vault's pool position has unlocked liquidity"; fi
    set -- $(chain acct "$(field "$L" POSITION_NFT_ACCOUNT)"); H=$(tool owner-of "$3")
    if [ "$H" = "$(field "$L" LP)" ]; then echo "PASS position NFT held by the program's pool-liquidity address $H"; else echo "FAIL position NFT held by $H"; fi
  elif [ "$LP_BPS" -gt 0 ]; then echo; echo "TODO the vault's own pool position is not created (step 4b)"; fi
else echo; echo "TODO pool not created (step 4)"; fi
