#!/bin/bash
# Step 3: open the vault for SHARP and create its token accounts. Fixes BURN_BPS,
# LP_BPS, REDEEM_FEE_BPS, the five stock tokens and the SHARP/SOL pool address for
# good. About 0.03 SOL. Signed by your wallet and the SHARP mint key (so nobody else
# can open the vault first).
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
ADDR=$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGS"); VAULT=$(field "$ADDR" VAULT)
# The pool-liquidity address's two token accounts (SHARP and wrapped SOL). Its own
# small transaction, sent right after the vault opens; it gives nobody any power.
lp_accounts() {
  if [ "$(chain acct "$(field "$ADDR" LP_SHARP)")" = MISSING ] || [ "$(chain acct "$(field "$ADDR" LP_WSOL)")" = MISSING ]; then
    echo "pool-liquidity address: $(field "$ADDR" LP), creating its two token accounts"
    chain send "$(tool lp-accounts "$PAYER" "$(chain blockhash)" "$SHARP_MINT")"
  fi
  for k in LP_SHARP LP_WSOL; do [ "$(chain acct "$(field "$ADDR" $k)")" != MISSING ] || die "$k was not created"; done
}
if [ "$(chain acct "$VAULT")" != MISSING ]; then
  echo "vault $VAULT is already open"; [ -n "${PROGRAMS:-}" ] || save PROGRAMS "$PROGS"; PROGRAMS="$PROGS"; vault_info; lp_accounts; exit 0
fi
# Starting reference rates (token units per lamport) for the five stocks, from live
# Jupiter quotes. The program refuses a stock swap that pays more than 1% under its
# reference; the allowance widens with time (see README, "Price floor"). The reference
# never moves down, so a quote that is too high only makes that stock wait.
RATES=""
for i in 0 1 2 3 4; do
  read -r OUT MIN IMPACT ROUTE <<< "$(chain quote "$WSOL" "${MINTS[$i]}" "$QUOTE_LAMPORTS" "$TMP/q.json")"
  R=$(tool rate "$QUOTE_LAMPORTS" "$OUT")
  echo "${NAMES[$i]}: $OUT units per $QUOTE_LAMPORTS lamports via $ROUTE (impact $IMPACT), rate $R"
  RATES="$RATES${RATES:+,}$R"
done
echo "Check these five against the prices you see elsewhere before you go on: they are the"
echo "program's starting references and cannot be set again."
echo "vault:           $VAULT"
echo "BURN_BPS:        $BURN_BPS  (of each fee deposit, buys SHARP and burns it)"
echo "LP_BPS:          $LP_BPS  (of each fee deposit, added to the SHARP/SOL pool and locked there)"
echo "stocks:          $(( (10000 - BURN_BPS - LP_BPS) / 5 )) of 10000 each, five tokens"
echo "REDEEM_FEE_BPS:  $REDEEM_FEE_BPS  (withheld on redeem, stays in the vault)"
echo "These three and the five stock tokens can never be changed after this."
ask "Open the vault (and create the pool-liquidity address's two token accounts)?"
TX=$(tool init "$PAYER" "$SHARP_KEY" "$(chain blockhash)" "$LEG_MINTS" "$PROGS" "$RATES" "$BURN_BPS" "$LP_BPS" "$REDEEM_FEE_BPS")
chain send "$TX"
save PROGRAMS "$PROGS"; PROGRAMS="$PROGS"
INFO=$(vault_info); echo "$INFO"
[ "$(field "$INFO" BURN_BPS)" = "$BURN_BPS" ] && [ "$(field "$INFO" LP_BPS)" = "$LP_BPS" ] && [ "$(field "$INFO" REDEEM_FEE_BPS)" = "$REDEEM_FEE_BPS" ] && [ "$(field "$INFO" SHARP_MINT)" = "$SHARP_MINT" ] && [ "$(field "$INFO" MINTS)" = "$LEG_MINTS" ] \
  || die "the vault on chain does not match amounts.env"
for k in VAULT_WSOL VAULT_SHARP VAULT_LEG0 VAULT_LEG1 VAULT_LEG2 VAULT_LEG3 VAULT_LEG4; do
  [ "$(chain acct "$(field "$ADDR" $k)")" != MISSING ] || die "$k was not created"
done
lp_accounts
echo "Step 3 done. Vault = $VAULT (send SOL here to feed it)"
