#!/bin/bash
# Step 2: put the vault program on chain. About 1.7 SOL of rent from your wallet
# (it stays in the program account). Your wallet becomes the upgrade authority until
# step 7 removes it.
source "$(dirname "$0")/common.sh"
if [ "$(chain acct "$PROGRAM_ID")" != MISSING ]; then echo "program already deployed"; solana program show "$PROGRAM_ID" -u "$RPC"; exit 0; fi
need SOURCE_REPO "Put the public repository address in launch/amounts.env (it is written into the program's security.txt)."
SO=target/deploy/sharp_vault.so
if ! grep -qaF "$SOURCE_REPO" "$SO" 2>/dev/null; then
  echo "writing $SOURCE_REPO into security.txt and rebuilding"
  python3 - "$SOURCE_REPO" <<'PY'
import re, sys
p = "programs/sharp_vault/src/lib.rs"
s = open(p).read()
s2, n = re.subn(r'"source_code\\0[^"\\]*\\0"', '"source_code\\\\0%s\\\\0"' % sys.argv[1], s)
assert n == 1, "security.txt source_code line not found"
open(p, "w").write(s2)
PY
  cargo build-sbf --offline --manifest-path programs/sharp_vault/Cargo.toml --arch v3 --sbf-out-dir target/deploy
fi
grep -qaF "$SOURCE_REPO" "$SO" || die "the built program does not carry $SOURCE_REPO"
grep -qaF "REPLACE_ME" "$SO" && die "the built program still has the placeholder repository"
grep -qaF "BEGIN SECURITY.TXT" "$SO" || die "security.txt missing from the build"
[ "$(solana address -k "$PROGRAM_KEY")" = "$PROGRAM_ID" ] || die "program key does not match $PROGRAM_ID"
echo "program:  $PROGRAM_ID  ($(wc -c < "$SO" | tr -d ' ') bytes)"
echo "sha256:   $(shasum -a 256 "$SO" | cut -d' ' -f1)"
ask "Deploy the vault program?"
solana program deploy "$SO" --program-id "$PROGRAM_KEY" -u "$RPC" -k "$PAYER"
solana program show "$PROGRAM_ID" -u "$RPC"
solana program show "$PROGRAM_ID" -u "$RPC" | grep -q "Authority: $(payer_address)" || die "upgrade authority is not your wallet"
echo "Step 2 done."
