#!/bin/bash
# Step 3: open the vault for SHARP and create its token accounts. Fixes BURN_BPS,
# REDEEM_FEE_BPS and the five stock tokens for good. About 0.02 SOL. Signed by your
# wallet and the SHARP mint key (so nobody else can open the vault first).
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."
[ "$(chain acct "$PROGRAM_ID")" != MISSING ] || die "the program is not deployed (step 2)"
check_token "$SHARP_MINT"
# Which token program each stock token lives under, read from chain.
PROGS=""
IFS=, read -ra MINTS <<< "$LEG_MINTS"; IFS=, read -ra NAMES <<< "$LEG_NAMES"
[ "${#MINTS[@]}" = 5 ] || die "LEG_MINTS needs five addresses"
for m in "${MINTS[@]}"; do
  a=$(chain acct "$m"); [ "$a" != MISSING ] || die "stock token $m not found"
  PROGS="$PROGS${PROGS:+,}${a%% *}"
done
VAULT=$(field "$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGS")" VAULT)
if [ "$(chain acct "$VAULT")" != MISSING ]; then
  echo "vault $VAULT is already open"; [ -n "${PROGRAMS:-}" ] || save PROGRAMS "$PROGS"; PROGRAMS="$PROGS"; vault_info; exit 0
fi
# Starting reference rates (token units per lamport) from live Jupiter quotes. The
# program refuses any later swap that pays more than 3% under its reference.
RATES=""
for i in 0 1 2 3 4; do
  read -r OUT MIN IMPACT ROUTE <<< "$(chain quote "$WSOL" "${MINTS[$i]}" "$QUOTE_LAMPORTS" "$TMP/q.json")"
  R=$(tool rate "$QUOTE_LAMPORTS" "$OUT")
  echo "${NAMES[$i]}: $OUT units per $QUOTE_LAMPORTS lamports via $ROUTE (impact $IMPACT), rate $R"
  RATES="$RATES${RATES:+,}$R"
done
if [ "$BURN_BPS" -gt 0 ]; then
  need SEED_SOL "Set it in launch/amounts.env: the buy and burn starting rate comes from the pool seed."
  R5=$(python3 -c "import sys; print(int(sys.argv[1])*int(sys.argv[3])//10000*10**12//int(sys.argv[2]))" "$(units "$SUPPLY" "$DECIMALS")" "$(units "$SEED_SOL" 9)" "$POOL_SHARE_BPS")
else
  R5=1
fi
echo "SHARP (buy and burn) starting rate from the pool seed: $R5"
echo "vault:           $VAULT"
echo "BURN_BPS:        $BURN_BPS  (of each fee deposit, buys SHARP and burns it)"
echo "REDEEM_FEE_BPS:  $REDEEM_FEE_BPS  (withheld on redeem, stays in the vault)"
echo "These two and the five stock tokens can never be changed after this."
ask "Open the vault?"
TX=$(tool init "$PAYER" "$SHARP_KEY" "$(chain blockhash)" "$LEG_MINTS" "$PROGS" "$RATES,$R5" "$BURN_BPS" "$REDEEM_FEE_BPS")
chain send "$TX"
save PROGRAMS "$PROGS"; PROGRAMS="$PROGS"
INFO=$(vault_info); echo "$INFO"
[ "$(field "$INFO" BURN_BPS)" = "$BURN_BPS" ] && [ "$(field "$INFO" REDEEM_FEE_BPS)" = "$REDEEM_FEE_BPS" ] && [ "$(field "$INFO" SHARP_MINT)" = "$SHARP_MINT" ] && [ "$(field "$INFO" MINTS)" = "$LEG_MINTS" ] \
  || die "the vault on chain does not match amounts.env"
for k in VAULT_WSOL VAULT_SHARP VAULT_LEG0 VAULT_LEG1 VAULT_LEG2 VAULT_LEG3 VAULT_LEG4; do
  [ "$(chain acct "$(field "$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGS")" $k)")" != MISSING ] || die "$k was not created"
done
echo "Step 3 done. Vault = $VAULT (send SOL here to feed it)"
