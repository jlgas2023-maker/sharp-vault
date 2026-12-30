#!/bin/bash
# Step 3b: an address lookup table with the vault's fixed accounts, so a crank
# transaction is smaller and a fee claim fits in the same transaction as a crank. About 0.01 SOL. Uses the standard solana CLI. The table
# holds no funds and gives no power over the vault.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need PROGRAMS "Run step 3 first."
LIST=$(field "$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS")" LOOKUP_ADDRESSES)
if [ -n "${VAULT_ALT:-}" ]; then
  # A run that stopped between making the table and filling it leaves it short. Add
  # only what is missing.
  TABLE="$VAULT_ALT"; TODO=$(chain table-missing "$TABLE" "$LIST")
  [ -n "$TODO" ] || { echo "lookup table already made: $TABLE"; exit 0; }
  echo "lookup table $TABLE is short of some of the vault's addresses (an earlier run stopped part way)"
  ask "Add the missing addresses?"
else
  ask "Create the lookup table?"
  # The table is made from a recent slot. On a public RPC the node that names the slot
  # can be ahead of the node that checks it ("is not a recent slot"), so use a finalized
  # slot and try a few times.
  OUT=""
  for TRY in 1 2 3 4 5; do
    OUT=$(solana address-lookup-table create -u "$RPC" -k "$PAYER" --commitment finalized 2>&1) && break
    echo "try $TRY did not land: $(echo "$OUT" | grep -m1 -i -E "recent slot|error")"; OUT=""; sleep 3
  done
  [ -n "$OUT" ] || die "the lookup table could not be made after five tries. Nothing was spent. Run this step again."
  echo "$OUT"
  TABLE=$(echo "$OUT" | sed -n 's/^Lookup Table Address: //p')
  [ -n "$TABLE" ] || die "could not read the table address"
  save VAULT_ALT "$TABLE"; TODO="$LIST"
fi
# Twenty addresses at a time: more would not fit in one transaction.
IFS=, read -ra ALL <<< "$TODO"
for (( i = 0; i < ${#ALL[@]}; i += 20 )); do
  PART=$(IFS=,; echo "${ALL[*]:$i:20}")
  solana address-lookup-table extend "$TABLE" --addresses "$PART" -u "$RPC" -k "$PAYER"
done
[ -z "$(chain table-missing "$TABLE" "$LIST")" ] || die "the lookup table $TABLE is not complete. Run this step again."
echo "Lookup table = $TABLE"
