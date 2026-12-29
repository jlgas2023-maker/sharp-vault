#!/bin/bash
# Collect the pool fees (SOL) into the vault, then swap what waits in the vault, in
# one run with no pause in between. Two positions earn fees: the launch position and
# the vault's own pool-liquidity position. Both are held by the program's
# pool-liquidity address, so anyone can send the claim and the SOL can only go to the
# vault. It never rests in a wallet. Sent from the throwaway crank key, not the launch
# wallet. One yes covers the claim and the swaps that follow (crank.sh shows each).
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need NFT_MINT "Run step 4 first."; need PROGRAMS "Run step 3 first."
cranker_ready
VAULT=$(field "$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS")" VAULT)
[ "$(chain acct "$VAULT")" != MISSING ] || die "the vault is not open (step 3)"
BEFORE=$(chain balance "$VAULT")
ask "Collect pool fees into the vault $VAULT and swap what is waiting?"
chain send "$(tool lp-claim "$CRANKER" "$(chain blockhash)" "$SHARP_MINT" "$NFT_MINT" "${LP_NFT_MINT:--}")"
echo "vault received $(( $(chain balance "$VAULT") - BEFORE )) lamports of fees"
AUTO_YES=1 exec "$(dirname "$0")/crank.sh"
