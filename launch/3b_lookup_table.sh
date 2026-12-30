#!/bin/bash
# Step 3b: an address lookup table with the vault's fixed accounts, so a crank
# transaction is smaller and a fee claim fits in the same transaction as a crank. About 0.01 SOL. Uses the standard solana CLI. The table
# holds no funds and gives no power over the vault.
source "$(dirname "$0")/common.sh"
need SHARP_MINT "Run step 1 first."; need PROGRAMS "Run step 3 first."
[ -z "${VAULT_ALT:-}" ] || { echo "lookup table already made: $VAULT_ALT"; exit 0; }
LIST=$(field "$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS")" LOOKUP_ADDRESSES)
ask "Create the lookup table?"
OUT=$(solana address-lookup-table create -u "$RPC" -k "$PAYER"); echo "$OUT"
TABLE=$(echo "$OUT" | sed -n 's/^Lookup Table Address: //p')
[ -n "$TABLE" ] || die "could not read the table address"
save VAULT_ALT "$TABLE"
# Twenty addresses at a time: more would not fit in one transaction.
IFS=, read -ra ALL <<< "$LIST"
for (( i = 0; i < ${#ALL[@]}; i += 20 )); do
  PART=$(IFS=,; echo "${ALL[*]:$i:20}")
  solana address-lookup-table extend "$TABLE" --addresses "$PART" -u "$RPC" -k "$PAYER"
done
echo "Lookup table = $TABLE"
