#!/bin/bash
# Step 2b: the public "verified build" record. Two things, both signed by your wallet
# or sent in its name:
#   1. writes a small on-chain record (about 0.003 SOL) saying which repository, commit
#      and build settings produce this program;
#   2. asks the public verifier (verify.osec.io, run by OtterSec) to rebuild that commit
#      and compare. When it agrees, explorers show the program as verified.
# Needs no Docker on this Mac: the script first checks that the program on chain has
# the recorded hash, the rebuild happens on the verifier's side.
# Do this before step 7: the record has to be signed by the upgrade authority.
source "$(dirname "$0")/common.sh"
[ "$(chain acct "$PROGRAM_ID")" != MISSING ] || die "the program is not deployed (step 2)"
verified_build
ME=$(payer_address)
onchain_matches_build; ONCHAIN="$VERIFIED_HASH"
if solana-verify get-program-pda -u "$RPC" --program-id "$PROGRAM_ID" --signer "$ME" >"$TMP/pda" 2>/dev/null && grep -q "$VERIFIED_COMMIT" "$TMP/pda"; then
  echo "the on-chain verify record already exists:"; cat "$TMP/pda"
else
  # Only writing the record needs the upgrade authority. With the record already on
  # chain this step still runs after step 7 (to ask the public verifier again).
  [ "$(program_authority)" = "$ME" ] || die "your wallet is not the program's upgrade authority, so it cannot sign the record"
  echo "program:  $PROGRAM_ID"
  echo "hash:     $ONCHAIN  (on chain, matches the recorded build)"
  echo "source:   $SOURCE_REPO at commit $VERIFIED_COMMIT"
  echo "build:    $VERIFY_IMAGE, --arch v3, library sharp_vault"
  ask "Write the verify record on chain?"
  # solana-verify wants a Solana CLI settings file even when the wallet and cluster
  # are given; a temporary one is written here so nothing on this Mac is changed.
  printf 'json_rpc_url: "%s"\nwebsocket_url: ""\nkeypair_path: "%s"\naddress_labels: {}\ncommitment: "confirmed"\n' "$RPC" "$PAYER" > "$TMP/cli.yml"
  solana-verify verify-from-repo -c "$TMP/cli.yml" -u "$RPC" -k "$PAYER" --program-id "$PROGRAM_ID" "$SOURCE_REPO" \
    --commit-hash "$VERIFIED_COMMIT" --library-name sharp_vault --arch v3 -b "$VERIFY_IMAGE" --skip-build -y
fi
[ -n "$ON_MAINNET" ] || { echo "not mainnet: skipping the public verifier"; echo "Step 2b done (record only)."; exit 0; }
ask "Ask the public verifier (verify.osec.io) to rebuild and compare? Sends no transaction."
solana-verify remote submit-job -u "$RPC" --program-id "$PROGRAM_ID" --uploader "$ME"
echo "Step 2b done. Check any time: https://verify.osec.io/status/$PROGRAM_ID"
