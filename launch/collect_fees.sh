#!/bin/bash
# Collect the pool fees (SOL) into the vault and swap what waits there. Two positions
# earn fees: the launch position and the vault's own pool-liquidity position. Both are
# held by the program's pool-liquidity address, so anyone can send the claim and the
# SOL can only go to the vault. It never rests in a wallet. Sent from the throwaway
# crank key, not the launch wallet. One yes covers the claim and the swaps.
#
# The claim and the first swaps go out as ONE transaction, so nobody can step in
# between the fees arriving and the swap. How it is put together:
#   1. the claim is run on the node without being sent, to learn what the vault will
#      hold once it lands;
#   2. swaps are worked out for that state, stock tokens first (the one whose price
#      floor has been loosening longest goes first), then one of the two pool slots;
#   3. claim + swaps are built as one transaction with the vault's lookup table
#      (step 3b). If it is over the network's size or account limit, or would fail,
#      the last swap is dropped and it is tried again, down to the claim alone.
# One transaction holds 64 accounts. The claim and the vault's own accounts use about
# 30 and a Jupiter route to a stock token about 22, so in practice this is the claim
# plus one stock swap, sometimes two. crank.sh then does the rest, one swap each.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need NFT_MINT "Run step 4 first."; need PROGRAMS "Run step 3 first."
cranker_ready
source "$(dirname "$0")/crank_lib.sh"
[ "$(chain acct "$VAULT")" != MISSING ] || die "the vault is not open (step 3)"
[ -n "${VAULT_ALT:-}" ] || echo "NOTE: no lookup table yet (step 3b). Fewer swaps will fit beside the claim."
BEFORE=$(chain balance "$VAULT")
ask "Collect pool fees into the vault $VAULT and swap what is waiting?"
claim_only() { tool lp-claim "$CRANKER" "$(chain blockhash)" "$SHARP_MINT" "$NFT_MINT" "${LP_NFT_MINT:--}"; }
AFTER=$(chain simulate "$(claim_only)" "$VAULT") || die "the fee claim would fail right now; nothing was sent"
echo "the claim will bring $(( AFTER - BEFORE )) lamports of fees"
INFO=$(vault_info "$AFTER")
# Stock slots, the oldest price reference first; then whichever pool slot is owed more,
# if the wait the two share is over.
ORDER=$(for i in 0 1 2 3 4; do echo "$(field "$INFO" "REF_TIME$i") $i"; done | sort -n | awk '{print $2}')
P=5; [ "$(field "$INFO" OWED6)" -le "$(( $(field "$INFO" OWED5) * 2 ))" ] || P=6
[ "$(chain slot)" -ge $(( $(field "$INFO" POOL_CRANK_SLOT) + $(field "$INFO" POOL_COOLDOWN_SLOTS) )) ] || P=""
SPECS=(); FILES=()
for s in $ORDER $P; do
  if prepare "$s" "$INFO" "$TMP/c$s.json"; then SPECS+=("$s:$AMOUNT:$MIN:$TMP/c$s.json"); FILES+=("$TMP/c$s.json"); fi
done
n=${#SPECS[@]}; SENT=""
while [ "$n" -ge 1 ]; do
  chain tables-many "$TMP/t.json" "${VAULT_ALT:-}" "${FILES[@]:0:$n}"
  if TX=$(tool collect-crank "$CRANKER" "$(chain blockhash)" "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS" "$NFT_MINT" "${LP_NFT_MINT:--}" "$TMP/t.json" "${SPECS[@]:0:$n}") \
     && chain simulate "$TX" >/dev/null; then
    if chain send "$TX"; then SENT=$n; echo "claim and $n swap(s) landed in one transaction"; fi
    break
  fi
  n=$((n - 1))
done
if [ -z "$SENT" ]; then
  echo "no swap could go in the claim's transaction this time; sending the claim on its own"
  chain send "$(claim_only)"
fi
AUTO_YES=1 exec "$(dirname "$0")/crank.sh"
