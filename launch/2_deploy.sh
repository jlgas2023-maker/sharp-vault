#!/bin/bash
# Step 2: put the vault program on chain. About 1.95 SOL of rent from your wallet
# (it stays in the program account and cannot be taken back once step 7 has run). Your wallet becomes the upgrade authority until
# step 7 removes it.
# Deploys launch/sharp_vault.so, the file built inside Docker by solana-verify, and
# nothing else. It never rebuilds: a local build does not match the Docker build byte
# for byte, and only the Docker build can be shown as verified on explorers.
source "$(dirname "$0")/common.sh"
if [ "$(chain acct "$PROGRAM_ID")" != MISSING ]; then echo "program already deployed"; solana program show "$PROGRAM_ID" -u "$RPC"; exit 0; fi
need SOURCE_REPO "Put the public repository address in launch/amounts.env (it is written into the program's security.txt)."
SO=launch/sharp_vault.so
[ -f "$SO" ] || die "$SO is missing. See 'Verified build' in README.md."
[ -f launch/verified-build.env ] || die "launch/verified-build.env is missing. See 'Verified build' in README.md."
source launch/verified-build.env
need VERIFIED_HASH "launch/verified-build.env has no hash."
command -v solana-verify >/dev/null || die "solana-verify is not installed (cargo install solana-verify)"
HASH=$(solana-verify get-executable-hash "$SO")
[ "$HASH" = "$VERIFIED_HASH" ] || die "$SO has hash $HASH, the recorded verified build is $VERIFIED_HASH. Not deploying a file that cannot be verified."
grep -qaF "$SOURCE_REPO" "$SO" || die "the built program does not carry $SOURCE_REPO"
grep -qaF "REPLACE_ME" "$SO" && die "the built program still has the placeholder repository"
grep -qaF "BEGIN SECURITY.TXT" "$SO" || die "security.txt missing from the build"
[ "$(solana address -k "$PROGRAM_KEY")" = "$PROGRAM_ID" ] || die "program key does not match $PROGRAM_ID"
echo "program:  $PROGRAM_ID  ($(wc -c < "$SO" | tr -d ' ') bytes)"
echo "file:     $SO"
echo "hash:     $HASH  (matches the recorded verified build, source commit $VERIFIED_COMMIT)"
ask "Deploy the vault program?"
solana program deploy "$SO" --program-id "$PROGRAM_KEY" -u "$RPC" -k "$PAYER"
solana program show "$PROGRAM_ID" -u "$RPC"
solana program show "$PROGRAM_ID" -u "$RPC" | grep -q "Authority: $(payer_address)" || die "upgrade authority is not your wallet"
[ "$(solana-verify get-program-hash -u "$RPC" "$PROGRAM_ID")" = "$VERIFIED_HASH" ] || die "the program on chain does not match the verified build hash"
echo "Step 2 done. The program on chain matches the verified build."
