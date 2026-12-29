# SHARP v2

SHARP is a plain Solana token with a fixed supply, traded in one SHARP/SOL pool, plus a
small on-chain vault program. Trading fees from the pool's liquidity position are sent
to the vault as SOL. Anyone can then trigger the vault's swaps. Each SOL deposit is
split by shares fixed when the vault is opened:

- `burn_bps`: buys SHARP and burns it.
- `lp_bps`: buys SHARP with half and adds it, with the other half as SOL, to the same
  SHARP/SOL pool as liquidity that is locked for good.
- the rest: five tokenized-stock tokens in equal parts.

The launch settings are 3333 / 3333 / 3334 (a third each; each stock token gets about
6.67% of fees). A holder can burn SHARP to take a pro-rata share of what the vault holds.

## What it is not

- Not shares of any company and not a claim on any brokerage account.
- Not issued, endorsed or backed by the issuers of the five stock tokens.
- The vault starts empty and grows only from pool trading fees that someone collects
  and sends in. If nobody trades or nobody collects, it does not grow.
- No promise about price, value or returns.

## The five tokens the vault buys

SPCXx, HOODx, ANTx, RKLB, PLTRx (mints in `launch/amounts.env`). They are Token-2022
tokens controlled by their issuers, who can freeze, pause or seize balances (including
the vault's) and who restrict who may hold them. Their terms exclude US persons.
Redeeming pays these tokens in kind to the redeeming wallet.

## Layout

    programs/sharp_vault/     the vault program (Anchor 1.2.2) and its LiteSVM tests
    test-programs/mock_swap/  swap stand-in used only by tests
    tools/sharp_launch/       builds and signs the launch transactions, with tests
    launch/                   numbered scripts, amounts.env, token metadata json,
                              sharp_vault.so (the verified build) and verified-build.env
    test.sh                   builds everything and runs every test

## Vault program rules

- `initialize` once per SHARP mint, signed by the mint keypair. Requires a legacy SPL
  mint with no mint authority and no freeze authority. Fixes for good: the five mints
  and their starting reference rates, the SHARP/SOL pool address, `burn_bps` (0 to
  5000), `lp_bps` (0 to 5000, the two together at most 7000) and `redeem_fee_bps`
  (0 to 300).
- `crank(slot, amount_in, min_out, swap_data)`: anyone. One swap per call through
  Jupiter v6 only. Each slot is owed its share of incoming SOL on chain. Output must
  land in the program's own token account for that slot and clear an on-chain price
  floor (next section). Only the vault address signs the swap: the caller's signature
  is not passed on to Jupiter. Slots 0 to 4 are the stock tokens. Slot 5 buys SHARP
  and burns it in the same instruction. Slot 6 is the liquidity slot: the SHARP it buys
  lands in an account owned by a second program address (the "lp" address) and the
  same amount of SOL is set aside next to it as wrapped SOL.
- `lp_add(liquidity)`: anyone. Adds what is waiting at the lp address to that address's
  own Meteora DAMM v2 position in the SHARP/SOL pool and permanently locks it in the
  same instruction. It refuses any other pool or position and refuses if anything in
  the position would be left unlocked. One call adds at most 0.5% of the pool's
  liquidity, and calls are at least 150 slots apart. Whatever does not fit the pool's
  ratio stays for the next call.
- `claim_lp_fees`: anyone. Moves the SOL fees of a position held by the lp address
  into the vault, where they are split like any other SOL that arrives. Two positions
  are held by the lp address: the launch position (its NFT is handed over in the same
  transaction that creates the pool and locks it) and the vault's own position. No
  wallet key can collect or redirect either one's fees.
- `redeem(amount, skip_mask)`: anyone holding SHARP. Burns it and pays the pro-rata
  share of the five stock tokens the vault holds and of its unswapped SOL, less
  `redeem_fee_bps`, which stays in the vault for the remaining holders. The last
  holder out pays no haircut. A stock token that cannot be paid (frozen, or its vault
  account is gone) can be skipped; skipping pays nothing extra elsewhere. If an issuer
  switches on a transfer hook, redeem passes the extra accounts along (not tested
  against a live hook).
- Not redeemable: the two liquidity positions held by the lp address, and any SHARP or
  SOL waiting at the lp address between the swap and the add. No instruction pays
  these to anyone. They can only go into the pool, where they stay locked.
- The lp address never signs a swap. The address that signs swaps does not own the
  positions.
- No admin, no withdraw, no pause, no fee switch, no setter of any kind.

## Price floor

A swap that pays less than the floor is refused and the SOL stays in the vault, where
it remains part of what a redeem pays. The floor limits what a careless or hostile
caller can lose for the vault on one swap; it is not a price promise of any kind.

**Burn and liquidity slots (5 and 6)** read the SHARP/SOL pool itself, inside the same
instruction, before the swap:

- the swap must pay at least the pool's rate less 1.5% (the pool's own 1% fee is
  inside that);
- one swap is at most 0.25% of the SOL in the pool, and the two slots share a pause of
  150 slots (about a minute) between swaps;
- there is no stored reference and nothing loosens with time. The floor follows the
  pool at once, up or down.

Pushing the pool's price just before a swap costs the pusher more in pool fees than
the capped swap can lose. Measured in the tests against the real Meteora program at a
1% fee: a push of 16.6% cost 0.00996 SOL in fees, and the most the swap behind it
could lose was 0.00255 SOL. While the pool's fee is above about 1.25% (the opening
hour, or if Meteora raises the fee) these two slots wait. With a small pool the size
cap is small: at 2 SOL of depth, about 0.005 SOL per swap, roughly 7 SOL a day for the
two slots together.

**Stock slots (0 to 4)** have no on-chain price source that covers all five tokens
around the clock, so each keeps a reference rate:

- set once at `initialize` from a live quote; never set again and never moved down;
- a swap must pay at least the reference less 1%;
- the allowance widens by 0.5% per hour without a swap of 0.2 SOL or more at a better
  rate, up to 10% after 20 hours; after that by 2% per day, never beyond 90%. A swap
  of 0.2 SOL or more above the widened floor winds the allowance back;
- the reference rises only on swaps of 0.2 SOL or more, by at most 0.5% per step and
  one step per hour per token. Small swaps never move it.

What this leaves open, measured in the tests with the true price unchanged and a
caller who takes every swap exactly at the floor: 1% at hour 0, 11.2% after 24 hours,
17.5% after 100 hours, 25.8% after 200 hours of no better swap. One honest swap of 0.2
SOL at the market rate brings it back to 1%. The slow 2% per day part exists because
the program is immutable: with a hard stop at 10%, a lasting fall of SOL against a
stock would stop that slot for good. The trade is that a slot nobody tends for days
can be swapped at a poor rate. Whoever runs `crank.sh` regularly keeps it tight.
When the market sits below a reference, that slot waits; nothing is lost while it
waits.

## Upgrade authority

Until `launch/7_make_immutable.sh` is run, the wallet that deployed the program can
replace the whole program with any code, which includes code that moves the vault's
assets. It has no other power. After step 7 nobody can change the program, and a bug
in it can never be fixed. `launch/go.sh` runs step 7 as its last step, behind a typed
`MAKE IMMUTABLE` gate, once the verified-build record is on chain.

## Build and test

    ./test.sh          # needs Anchor 1.2.2, Rust 1.89.0, Solana CLI with build-sbf

60 tests: 44 on the vault program in LiteSVM with a stand-in swap program, and 16 on
the launch tool against the real Metaplex and Meteora DAMM v2 program binaries (pool
creation with lock and hand-over in one transaction, the opening fee, the vault's own
position, pool-priced swaps, later adds, fee claims). Jupiter itself is not part of
the test suite.

## Verified build

The program that gets deployed is `launch/sharp_vault.so`. It was built inside Docker:

    solana-verify build --library-name sharp_vault --arch v3 \
        -b solanafoundation/solana-verifiable-build:4.1.2

`launch/verified-build.env` records its hash, the source commit it was built from and
the image. `launch/2_deploy.sh` deploys only that file and refuses if its hash differs
from the recorded one. A normal local build does not match the Docker build byte for
byte, so it is never deployed.

After deploy, `launch/2b_verify.sh` writes the on-chain verify record and asks the
public verifier to rebuild the commit:

    solana-verify verify-from-repo --skip-build --program-id Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7 \
        https://github.com/jlgas2023-maker/sharp-vault --commit-hash <VERIFIED_COMMIT> \
        --library-name sharp_vault --arch v3 -b solanafoundation/solana-verifiable-build:4.1.2
    solana-verify remote submit-job --program-id Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7 \
        --uploader <deploy wallet>

To check it yourself: `solana-verify get-program-hash Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7`
must print the hash in `launch/verified-build.env`.

## Launch order

`launch/go.sh` runs: 2 deploy, 2b verify record, 1 token, 3 open the vault, 3b lookup
table, 4 pool (create, seed, lock, hand the position NFT to the lp address, all in one
transaction, then 4b the vault's own position straight after), 5 a read-only check of
the lock, 6 read-only report, 7 make immutable. The program goes first so that steps
1, 3 and 4 follow each other without a wait.

`SEED_SOL="auto"` in `launch/amounts.env` seeds the pool with what the launch wallet
holds at step 4, less `KEEP_BACK_SOL` and 0.05 SOL for that step, and refuses under
0.5 SOL.

Every script checks the cluster's genesis hash and stops if it is not Solana mainnet.

### Opening fee

`OPEN_FEE_BPS=500` and `OPEN_FEE_DECAY_SECONDS=3600`: the pool charges 5% per trade
when it opens and steps down evenly to the 1% base fee over one hour (400 steps of 9
seconds), then stays at 1%. The schedule is fixed in the pool at creation. The tool
refuses an opening fee above 5% or below the base fee, and a step-down shorter than a
minute or longer than a day. The fee is collected in SOL. Of every fee, opening or
base, Meteora keeps 20% and the position gets 80%, which goes to the vault. Checked in
the tests on the real program: 5% at the start, 4% at 15 minutes, 3% at 30 minutes,
exactly 1% from one hour on.

### If someone makes the pool first

The pool address follows from the SHARP mint. Between step 1 (the mint exists) and
step 4 a stranger could create a SHARP/SOL pool of this type first. They could not
take anything: the supply sits in the launch wallet. But step 4 would then fail, and
the vault opened in step 3 points at that address for good. `4_pool.sh` detects a pool
that the launch wallet did not create and stops. The way out is a fresh start with a
new mint: delete `launch/state.env` and `launch/sharp-mint.json`, run `go.sh` again
(the program stays deployed). Cost: about 0.05 SOL for the abandoned token and vault.
Do not pause between steps 1, 3 and 4.

### After launch

- `collect_fees.sh`: claims both positions' fees into the vault and runs the swaps in
  the same run. Permissionless; sent from a throwaway key (`launch/cranker.json`,
  made on first use, holds only a little SOL for transaction fees), not from the
  launch wallet. The launch wallet is not needed for anything after step 7.
- `crank.sh`: the swaps and liquidity adds. It asks for at least the higher of
  Jupiter's quoted minimum and the program's floor, keeps burn and liquidity swaps
  within the size cap, and shrinks a stock swap until its price impact is under
  `MAX_IMPACT_PCT`. The tool refuses a route that names the signing wallet or any
  signer other than the vault, and only creates token accounts for the vault's own
  mints.

## Third parties and what they can do

- **Meteora (DAMM v2 program `cpamd...`)**: upgradeable by its team. Its operators can
  disable a pool, change a pool's fee (up to 10%), and Meteora takes 20% of every fee.
  The lock and fee behaviour here was tested against the program as it was on mainnet
  on 2026-12-29.
- **Jupiter v6**: upgradeable by its team. The vault only accepts a swap whose result
  it can check afterwards (SOL spent, tokens received in its own account, floor).
- **Stock token issuers**: all five mints have a freeze authority, a permanent
  delegate, a pause switch and a transfer-hook setting with no hook set today. Four
  are xStocks with 8 decimals; RKLB is a Backpack Securities mint with 6 decimals. An
  issuer can freeze, pause or take the vault's balance of its token. A frozen token
  blocks only its own slot.
- **Other SHARP pools**: anyone can open another pool for SHARP. Fees from pools other
  than the launch pool do not reach the vault.

## Security contact

Embedded in the program as security.txt. See `SECURITY.md`.
