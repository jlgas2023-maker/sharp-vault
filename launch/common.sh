# Shared by every launch script. Sourced, not run.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.local/share/solana/install/active_release/bin:$HOME/.cargo/bin:$PATH"
AMOUNTS="${AMOUNTS:-launch/amounts.env}"; STATE="${STATE:-launch/state.env}"
source "$AMOUNTS"
# state.env holds results of earlier steps. It is read as plain KEY="value" lines with
# a fixed list of names and plain characters only; it is never run as shell.
if [ -f "$STATE" ]; then
  while IFS= read -r line || [ -n "$line" ]; do
    [ -n "$line" ] || continue
    [[ "$line" =~ ^(SHARP_MINT|PROGRAMS|AUTO_SEED_LAMPORTS|NFT_MINT|POOL_TX|LP_NFT_MINT|VAULT_ALT)=\"([A-Za-z0-9,]+)\"$ ]] \
      || { echo "STOP: $STATE has a line this script does not accept: $line" >&2; exit 1; }
    printf -v "${BASH_REMATCH[1]}" %s "${BASH_REMATCH[2]}"
  done < "$STATE"
fi
export RPC="${RPC:-https://api.mainnet-beta.solana.com}"
export JUP_API JUP_MAX_ACCOUNTS JUP_SLIPPAGE_BPS
PAYER="${PAYER:-$HOME/.config/solana/id.json}"
# A throwaway key that sends the permissionless transactions (fee claims, cranks, pool
# adds). It holds a few cents of SOL and nothing else, so nothing a swap route names
# can touch the launch wallet.
CRANKER="${CRANKER:-launch/cranker.json}"
export PRIORITY_MICRO_LAMPORTS="${PRIORITY_MICRO_LAMPORTS:-50000}"
MAINNET_GENESIS=5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d
VERIFIED_ENV="${VERIFIED_ENV:-launch/verified-build.env}"
OPEN_FEE_BPS="${OPEN_FEE_BPS:-$POOL_FEE_BPS}"; OPEN_FEE_DECAY_SECONDS="${OPEN_FEE_DECAY_SECONDS:-0}"
SHARP_KEY="${SHARP_KEY:-launch/sharp-mint.json}"
NFT_KEY="${NFT_KEY:-launch/position-nft.json}"
LP_NFT_KEY="${LP_NFT_KEY:-launch/lp-position-nft.json}"
LP_BPS="${LP_BPS:-0}"
PROGRAM_KEY="target/deploy/sharp_vault-keypair.json"
PROGRAM_ID=Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7
TOKEN_PROGRAM=TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA
WSOL=So11111111111111111111111111111111111111112
CP_AMM=cpamdpZCGKUy5JxQXB4dcpGPiikHawvSWAd6mEn1sGG
TMP="${TMPDIR:-/tmp}/sharp-launch.$$"; mkdir -p "$TMP"; trap 'rm -rf "$TMP"' EXIT

cargo build -q --offline -p sharp_launch
tool() { target/debug/sharp_launch "$@"; }
chain() { python3 launch/lib.py "$@"; }
save() { echo "$1=\"$2\"" >> "$STATE"; }
die() { echo "STOP: $*" >&2; exit 1; }
ask() { [ -z "${AUTO_YES:-}" ] || return 0; read -r -p "$1 Type yes to send: " ok; [ "$ok" = yes ] || die "not sent"; }
# need VAR "what to do": stop if a setting or an earlier step's result is missing
need() { [ -n "${!1:-}" ] || die "$1 is not set. $2"; }
payer_address() { solana address -k "$PAYER"; }
# units WHOLE DECIMALS -> base units (exact, accepts decimals like 12.5)
units() { python3 -c "from decimal import Decimal as D; import sys; v=D(sys.argv[1])*10**int(sys.argv[2]); assert v==int(v) and v>0; print(int(v))" "$1" "$2"; }
# sol LAMPORTS -> SOL as a decimal string
sol() { python3 -c "import sys; print(f'{int(sys.argv[1])/10**9:.4f}'.rstrip('0').rstrip('.'))" "$1"; }
KEEP_BACK_SOL="${KEEP_BACK_SOL:-0.15}"
# resolve_seed RESERVE_LAMPORTS: sets SEED_LAMPORTS, the SOL that goes into the pool.
# A number in SEED_SOL is used as is. SEED_SOL="auto" means: wallet balance, minus
# KEEP_BACK_SOL (for the make-immutable transaction and the throwaway crank key),
# minus RESERVE_LAMPORTS (what pool creation and the vault's own position cost),
# rounded down to 0.01 SOL. Worked out at step 4, when everything before it is paid.
resolve_seed() {
  need SEED_SOL "Set it in launch/amounts.env: a number of SOL, or auto."
  SEED_IS_NEW=""
  if [ "$SEED_SOL" != auto ]; then SEED_LAMPORTS=$(units "$SEED_SOL" 9); return; fi
  if [ -n "${AUTO_SEED_LAMPORTS:-}" ]; then SEED_LAMPORTS="$AUTO_SEED_LAMPORTS"; return; fi
  local bal keep; bal=$(chain balance "$(payer_address)"); keep=$(units "$KEEP_BACK_SOL" 9)
  SEED_LAMPORTS=$(( (bal - keep - $1) / 10000000 * 10000000 ))
  echo "pool seed (auto): wallet holds $(sol "$bal") SOL, keeping back $KEEP_BACK_SOL SOL for later steps and $(sol "$1") SOL for rent and fees up to the pool"
  [ "$SEED_LAMPORTS" -ge 500000000 ] || die "the automatic pool seed would be $(sol "$SEED_LAMPORTS") SOL, under the 0.5 SOL minimum. Add SOL to the wallet."
  echo "pool seed (auto): $(sol "$SEED_LAMPORTS") SOL"
  SEED_IS_NEW=1
}
# quote IN_MINT OUT_MINT AMOUNT FILE: a Jupiter quote. Sets OUT, MIN, IMPACT and ROUTE
# and writes the quote to FILE. Returns 1 when Jupiter has none (lib.py says why).
# Not `read ... <<< "$(chain quote ...)"`: that hides a failed quote and reads nothing.
quote() {
  local q; OUT=""; MIN=""; IMPACT=""; ROUTE=""
  q=$(chain quote "$@") || return 1
  read -r OUT MIN IMPACT ROUTE <<< "$q"
  [ -n "$ROUTE" ]
}
# field "K=V lines" K -> V
field() { echo "$1" | sed -n "s/^$2=//p"; }

# The cluster is identified by its genesis hash, not by the address typed in RPC.
# EXPECT_GENESIS=<hash> is only for rehearsals on a local test validator.
GENESIS=$(chain genesis)
[ "$GENESIS" = "${EXPECT_GENESIS:-$MAINNET_GENESIS}" ] || die "$RPC is not Solana mainnet (genesis $GENESIS)"
if [ "$GENESIS" = "$MAINNET_GENESIS" ]; then ON_MAINNET=1; echo "cluster: Solana mainnet ($RPC)"; else ON_MAINNET=""; echo "cluster: TEST cluster $GENESIS ($RPC)"; fi
echo "wallet:  $(payer_address)"

# program_authority -> the upgrade authority's address, or "none"
program_authority() {
  solana program show "$PROGRAM_ID" -u "$RPC" --output json | python3 -c "import json,sys; a=json.load(sys.stdin).get('authority'); print(a if a and a.lower()!='none' else 'none')"
}
# verified_build: loads the recorded Docker build (hash, commit, image) or stops
verified_build() {
  [ -f "$VERIFIED_ENV" ] || die "$VERIFIED_ENV is missing. See 'Verified build' in README.md."
  VERIFIED_HASH=$(sed -n 's/^VERIFIED_HASH=\([0-9a-f]\{64\}\)$/\1/p' "$VERIFIED_ENV")
  VERIFIED_COMMIT=$(sed -n 's/^VERIFIED_COMMIT=\([0-9a-f]\{40\}\)$/\1/p' "$VERIFIED_ENV")
  VERIFY_IMAGE=$(sed -n 's/^VERIFY_IMAGE=\([A-Za-z0-9._:\/@-]*\)$/\1/p' "$VERIFIED_ENV")
  [ -n "$VERIFIED_HASH" ] && [ -n "$VERIFIED_COMMIT" ] && [ -n "$VERIFY_IMAGE" ] || die "$VERIFIED_ENV needs VERIFIED_HASH, VERIFIED_COMMIT and VERIFY_IMAGE"
  command -v solana-verify >/dev/null || die "solana-verify is not installed (cargo install solana-verify)"
}
# onchain_matches_build: stops unless the program on chain is byte for byte the recorded build
onchain_matches_build() {
  local h; h=$(solana-verify get-program-hash -u "$RPC" "$PROGRAM_ID")
  [ "$h" = "$VERIFIED_HASH" ] || die "the program on chain has hash $h, the recorded verified build is $VERIFIED_HASH"
}
# cranker_ready: makes the throwaway key if needed and stops until it holds a little SOL
cranker_ready() {
  [ -f "$CRANKER" ] || solana-keygen new --no-bip39-passphrase -s -o "$CRANKER" >/dev/null
  CRANKER_ADDRESS=$(solana address -k "$CRANKER")
  [ "$CRANKER_ADDRESS" != "$(payer_address)" ] || echo "NOTE: CRANKER is the launch wallet. A separate throwaway key is safer."
  local b; b=$(chain balance "$CRANKER_ADDRESS")
  [ "$b" -ge 3000000 ] || die "the throwaway crank key $CRANKER_ADDRESS holds $(sol "$b") SOL. Send it about 0.02 SOL from any wallet (it pays transaction fees only), then run this again."
  echo "crank key: $CRANKER_ADDRESS ($(sol "$b") SOL, pays transaction fees only)"
}
# pool_info POOL_ADDRESS -> K=V lines read from the pool account
pool_info() {
  local p; p=$(chain acct "$1"); [ "$p" != MISSING ] || die "the pool is not there (step 4)"
  set -- $p; [ "$1" = "$CP_AMM" ] || die "the pool account is not Meteora's"
  tool pool-info "$3" "$(chain now)"
}

# Reads the mint and its metadata from chain and checks every scanner-facing property.
# Stops the calling script if any check fails.
check_token() {
  local mint="$1" m md
  m=$(chain acct "$mint"); [ "$m" != MISSING ] || die "mint $mint is not on chain"
  md=$(chain acct "$(tool metadata "$mint")"); [ "$md" != MISSING ] || die "metadata account is not on chain"
  set -- $m; local mo="$1" mdata="$3"; set -- $md
  tool check-token "$mo" "$mdata" "$1" "$3" "$TOKEN_NAME" "$TOKEN_SYMBOL" "$TOKEN_URI" "$DECIMALS" "$(units "$SUPPLY" "$DECIMALS")" \
    || die "token checks failed. Do not go on to the next step."
}
# vault_info [LAMPORTS] -> K=V lines for the vault (after splitting any unallocated SOL).
# With LAMPORTS: as it will be once the vault holds that much (a fee claim about to land).
vault_info() {
  local lamports="${1:-}"
  local vault v
  vault=$(field "$(tool addresses "$SHARP_MINT" "$LEG_MINTS" "$PROGRAMS")" VAULT)
  v=$(chain acct "$vault"); [ "$v" != MISSING ] || die "the vault is not open yet (step 3)"
  set -- $v
  tool vault "$3" "${lamports:-$2}" "$(chain rent "$(echo "$3" | base64 -d | wc -c | tr -d ' ')")" "$(chain now)"
}
