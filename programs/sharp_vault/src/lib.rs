//! SHARP v2 backing vault.
//!
//! SHARP is a plain fixed-supply SPL token. This program holds what backs it:
//! five stock tokens, bought with SOL that anyone may send to the vault address.
//!
//! - `initialize` (once per SHARP mint, must be signed by the mint's own keypair, and
//!   only after the mint authority is gone) fixes the five component mints and a
//!   starting reference rate per stock leg.
//! - Anyone may send SOL to the vault address with a plain transfer.
//! - `crank` (anyone) splits SOL that has arrived: the burn and liquidity shares first,
//!   the rest five ways in equal parts (tracked per slot in `owed`), then swaps one
//!   slot's SOL with ONE CPI into the whitelisted swap program. Only the vault address
//!   signs inside that CPI. The bought tokens must land in the vault's own token
//!   account, the caller's `min_out` must be met, and the price paid must not be worse
//!   than the on-chain floor.
//! - Floor for the five stock legs (slots 0 to 4). The program has NO price feed for
//!   them. Each leg keeps a reference rate. A crank may pay at most 1% below the
//!   loosened reference. The loosening is 0.5% per hour for the first 20 hours (10%),
//!   then 2% per day, and it stops for good at `MAX_TOTAL_DECAY_BPS` (20%). So the
//!   worst a crank can ever be is about 20.8% below the reference, however long the
//!   leg has been left alone. A crank at a better price than the loosened reference
//!   winds the loosening back to the price it paid. Every stock crank is at least
//!   0.2 SOL, so there is no small crank that spends a leg's SOL without being large
//!   enough to do that. The stored reference never moves down. It moves up at most
//!   0.5% per step and one step per hour. If the market moves further than the band
//!   the leg stops buying until the loosening catches up or the price comes back; past
//!   the 20% stop it waits for the price to come back. Its SOL stays in the vault and
//!   stays redeemable.
//! - Floor for the buy and burn (slot 5) and the liquidity slot (slot 6): the SHARP/SOL
//!   pool's own price, read from the pool account before the swap. The crank must get
//!   at least that price less 1.5%, may be at most 0.25% of the pool's SOL depth, and
//!   the two slots share a cooldown of 150 Solana slots (about a minute). A crank must
//!   also be at least half of the largest crank the slot could make right now, so a
//!   dust crank cannot start the cooldown.
//! - Buy and burn: a share of incoming SOL (`burn_bps`, fixed at initialize, 0 to 5000,
//!   no setter) is set aside in slot 5. A crank on slot 5 swaps it for SHARP into the
//!   vault's own SHARP account and burns it in the same instruction.
//! - Liquidity slot: a share of incoming SOL (`lp_bps`, fixed at initialize, 0 to 5000,
//!   burn_bps + lp_bps at most 7000, no setter) is set aside in slot 6. A crank on slot
//!   6 swaps part of it for SHARP that lands in a token account owned by a second
//!   program address ("lp") and wraps the matching SOL into that address's wrapped SOL
//!   account. `lp_add` (anyone) then adds both to a Meteora DAMM v2 position in the
//!   SHARP/SOL pool that the lp address owns, and locks what was added for good. One
//!   call adds at most 0.5% of the pool's liquidity, with the same kind of cooldown,
//!   and must add at least half of what it could (the cap, or what the two accounts
//!   can pay for), so a dust add cannot start the cooldown either.
//!   The lp address never signs a swap. Its positions are not part of `redeem`.
//!   `claim_lp_fees` (anyone) moves the fees of any position the lp address owns into
//!   the vault as plain SOL, where they are split like any other SOL that arrives.
//! - `redeem` (any holder) burns SHARP and pays the caller that share of everything
//!   the vault holds: the five tokens in kind plus SOL not yet swapped, less a haircut
//!   (`redeem_fee_bps`, fixed at initialize, 0 to 300, no setter) that stays in the
//!   vault for the remaining holders. The last holder out is paid in full.
//! - There is no instruction that lets any key withdraw, pause, change the mints or
//!   change the rules. The only standing power is the program upgrade authority,
//!   which can replace this whole program until it is given up.
//!
//! The floors limit how bad a single crank can be. They do not prove a crank got the
//! best price.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::{
    instruction::{AccountMeta, Instruction},
    program::{invoke, invoke_signed},
};
use anchor_spl::associated_token::get_associated_token_address_with_program_id;
use anchor_spl::token;
use anchor_spl::token_interface::{self, Burn, Mint, TokenAccount, TokenInterface};

declare_id!("Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7");

/// security.txt (https://github.com/neodyme-labs/solana-security-txt format), embedded
/// by hand so the build needs no extra crate. 
#[cfg(not(feature = "no-entrypoint"))]
#[cfg_attr(target_os = "solana", link_section = ".security.txt")]
#[allow(dead_code)]
#[no_mangle]
pub static security_txt: &str = concat!(
    "=======BEGIN SECURITY.TXT V1=======\0",
    "name\0SHARP vault\0",
    "project_url\0https://investwithmeh.io\0",
    "contacts\0link:https://investwithmeh.io\0",
    "policy\0https://github.com/jlgas2023-maker/sharp-vault/blob/main/SECURITY.md\0",
    "source_code\0https://github.com/jlgas2023-maker/sharp-vault\0",
    "=======END SECURITY.TXT V1=======\0"
);

pub const LEGS: usize = 5;
/// Slot 5 is the buy-and-burn slot (SOL -> SHARP -> burned). Slots 0..5 are the legs.
pub const BURN_SLOT: usize = 5;
/// Slot 6 is the liquidity slot (SOL -> SHARP + SOL -> locked pool liquidity).
pub const LP_SLOT: usize = 6;
pub const SLOTS: usize = 7;
pub const MAX_BURN_BPS: u16 = 5_000;
pub const MAX_LP_BPS: u16 = 5_000;
/// burn_bps + lp_bps may be at most this, so the five legs always get at least 30%.
pub const MAX_BURN_PLUS_LP_BPS: u16 = 7_000;
pub const LP_SEED: &[u8] = b"lp";
pub const FEE_SEED: &[u8] = b"fee";
/// Meteora DAMM v2. The only program the lp address ever signs for.
pub const CP_AMM_ID: Pubkey = pubkey!("cpamdpZCGKUy5JxQXB4dcpGPiikHawvSWAd6mEn1sGG");
pub const CP_AMM_AUTHORITY: Pubkey = pubkey!("HLnpSz9h2S4hiLQ43rnSD9XkcUThA7B8hQMKmDaiTLcC");
const IX_ADD_LIQUIDITY: [u8; 8] = [181, 157, 89, 67, 143, 182, 52, 72];
const IX_PERMANENT_LOCK: [u8; 8] = [165, 176, 125, 6, 231, 171, 186, 213];
const IX_CLAIM_POSITION_FEE: [u8; 8] = [180, 38, 154, 17, 133, 33, 162, 211];
pub const MAX_REDEEM_FEE_BPS: u16 = 300;
pub const VAULT_SEED: &[u8] = b"vault";
pub const WSOL_MINT: Pubkey = pubkey!("So11111111111111111111111111111111111111112");

/// The only program `crank` may CPI into: Jupiter v6.
#[cfg(not(feature = "test-swap"))]
pub const SWAP_PROGRAM_ID: Pubkey = pubkey!("JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4");
/// Test builds only: the local mock swap program. Never deploy a `test-swap` build.
#[cfg(feature = "test-swap")]
pub const SWAP_PROGRAM_ID: Pubkey = pubkey!("7aHM3mDq3fjUdFxbc7vkYLUtMuhAxVTGs8bbUV64YV3W");

/// Rates are token base units received per lamport, times this scale.
pub const RATE_SCALE: u128 = 1_000_000_000_000;
/// Stock legs: a crank may be at most this far below the loosened reference (1%).
pub const TOLERANCE_BPS: u128 = 100;
/// Stock legs: the reference loosens by this much per hour (0.5%) ...
pub const DECAY_BPS_PER_HOUR: u128 = 50;
/// ... up to this much (10%, reached after 20 hours) ...
pub const MAX_DECAY_BPS: u128 = 1_000;
/// ... and after that by this much per day (2%), until `MAX_TOTAL_DECAY_BPS`.
pub const SLOW_DECAY_BPS_PER_DAY: u128 = 200;
/// THE CAP ON THE LOOSENING. The loosening of a stock leg's reference never goes past
/// this in total: 2_000 = 20%, reached 5 days after the first 20 hours. With the 1%
/// tolerance, no stock crank can ever pay more than about 20.8% under its reference.
/// The price of the cap: if a stock gets dearer in SOL by more than the cap allows
/// (about 26%: 1 / (0.80 * 0.99) = 1.263), that leg stops buying until the price comes
/// back; its SOL waits in the vault and stays redeemable. The same happens if someone
/// pays to push a reference that far above the market (see README, residual risks).
/// Any value from MAX_DECAY_BPS (a hard 10% cap, slow valve off) to under 10_000
/// builds; the tests are written against this constant.
pub const MAX_TOTAL_DECAY_BPS: u128 = 2_000;
const _: () = assert!(MAX_TOTAL_DECAY_BPS >= MAX_DECAY_BPS && MAX_TOTAL_DECAY_BPS < BPS);
/// Stock legs: one step can raise the reference by at most this much (0.5%).
pub const MAX_RAISE_BPS: u128 = 50;
/// Stock legs: at least this long between two raises of one leg's reference (1 hour).
pub const RAISE_GAP_SECS: i64 = 3_600;
/// Stock legs: only cranks of at least this size (0.2 SOL) move a reference at all.
pub const REF_MIN_LAMPORTS: u64 = 200_000_000;
/// Smallest stock leg swap per crank: the same 0.2 SOL, so every stock crank is large
/// enough to move the reference and a leg's SOL cannot be spent in small cranks that
/// leave the loosening running. A leg owed less simply waits for more SOL.
pub const MIN_LEG_LAMPORTS: u64 = REF_MIN_LAMPORTS;
/// Smallest burn or liquidity slot swap per crank: 0.001 SOL. On top of this a crank
/// must be at least half of the largest one the slot could make (see `crank`).
pub const MIN_POOL_LAMPORTS: u64 = 1_000_000;
/// Burn and liquidity slots: a crank must get at least the pool's own price less this
/// (1.5%: the pool's 1% fee, the crank's own price impact, and a little room).
pub const POOL_TOLERANCE_BPS: u128 = 150;
/// Burn and liquidity slots: a crank may be at most this share of the pool's SOL depth
/// (0.25%), so pushing the pool price around one crank costs more in pool fees than
/// the crank is worth.
pub const POOL_CRANK_CAP_BPS: u128 = 25;
/// Burn and liquidity slots share this cooldown between cranks (about one minute).
pub const POOL_COOLDOWN_SLOTS: u64 = 150;
/// `lp_add` may add at most this share of the pool's liquidity per call (0.5%).
pub const LP_ADD_CAP_BPS: u128 = 50;
/// Byte offsets in a DAMM v2 pool account: liquidity (u128) and the current sqrt price
/// (u128, Q64.64).
pub const POOL_LIQUIDITY_OFFSET: usize = 360;
pub const POOL_SQRT_PRICE_OFFSET: usize = 456;
const BPS: u128 = 10_000;

#[program]
pub mod sharp_vault {
    use super::*;

    /// Remaining accounts: the five component mints, in order.
    /// `ref_rates` are the starting reference rates of the five stock legs.
    pub fn initialize(
        ctx: Context<Initialize>,
        ref_rates: [u128; LEGS],
        burn_bps: u16,
        lp_bps: u16,
        redeem_fee_bps: u16,
    ) -> Result<()> {
        let m = &ctx.accounts.sharp_mint;
        require!(burn_bps <= MAX_BURN_BPS, VaultError::BadBurnBps);
        require!(lp_bps <= MAX_LP_BPS && burn_bps + lp_bps <= MAX_BURN_PLUS_LP_BPS, VaultError::BadLpBps);
        require!(redeem_fee_bps <= MAX_REDEEM_FEE_BPS, VaultError::BadRedeemFee);
        // SHARP must be a plain SPL token (no extensions of any kind).
        require_keys_eq!(*m.to_account_info().owner, token::ID, VaultError::SharpNotFinal);
        // SHARP must already be final: nobody can mint more or freeze accounts.
        require!(
            Option::<Pubkey>::from(m.mint_authority).is_none()
                && Option::<Pubkey>::from(m.freeze_authority).is_none()
                && m.supply > 0,
            VaultError::SharpNotFinal
        );
        let rem = ctx.remaining_accounts;
        require!(rem.len() == LEGS, VaultError::BadAccounts);
        let mut mints = [Pubkey::default(); LEGS];
        let mut programs = [Pubkey::default(); LEGS];
        for i in 0..LEGS {
            require!(ref_rates[i] > 0, VaultError::ZeroRate);
            let info = &rem[i];
            let owner = *info.owner;
            require!(
                owner == anchor_spl::token::ID || owner == anchor_spl::token_2022::ID,
                VaultError::BadMint
            );
            let _m: InterfaceAccount<Mint> = InterfaceAccount::try_from(info)?;
            for j in 0..i {
                require!(mints[j] != info.key(), VaultError::BadMint);
            }
            require!(
                info.key() != m.key() && info.key() != WSOL_MINT,
                VaultError::BadMint
            );
            mints[i] = info.key();
            programs[i] = owner;
        }
        let now = Clock::get()?.unix_timestamp;
        let v = &mut ctx.accounts.vault;
        v.sharp_mint = m.key();
        v.bump = ctx.bumps.vault;
        v.mints = mints;
        v.token_programs = programs;
        v.owed = [0; SLOTS];
        v.ref_rate = ref_rates;
        v.ref_time = [now; LEGS];
        v.raise_time = [now; LEGS];
        v.pool_crank_slot = 0;
        v.lp_add_slot = 0;
        v.burn_bps = burn_bps;
        v.burned = 0;
        v.redeem_fee_bps = redeem_fee_bps;
        v.lp_bps = lp_bps;
        let (lp, lp_bump) = Pubkey::find_program_address(&[LP_SEED, v.sharp_mint.as_ref()], &crate::ID);
        v.lp = lp;
        v.lp_bump = lp_bump;
        // The one SHARP/SOL pool the liquidity slot may add to: Meteora's customizable
        // pool address for this pair (there can only be one).
        let (hi, lo) = if v.sharp_mint.to_bytes() > WSOL_MINT.to_bytes() {
            (v.sharp_mint, WSOL_MINT)
        } else {
            (WSOL_MINT, v.sharp_mint)
        };
        v.pool = Pubkey::find_program_address(&[b"cpool", hi.as_ref(), lo.as_ref()], &CP_AMM_ID).0;
        v.lp_liquidity = 0;
        Ok(())
    }

    /// Swap `amount_in` lamports of leg `leg`'s share into that leg's token.
    ///
    /// Remaining accounts: the five vault token accounts in order (writable), then the
    /// vault's SHARP account (always, so it is checked on every crank), then (for
    /// `leg` 5, the buy and burn) the SHARP mint, writable, or (for `leg` 6, the
    /// liquidity slot) the lp address's SHARP account and its wrapped SOL account, both
    /// writable, and for legs 5 and 6 the SHARP/SOL pool account, then the accounts of
    /// the swap instruction exactly as the swap program expects them. No account other
    /// than the vault signs inside the swap.
    ///
    /// Size: a stock leg crank is at least `MIN_LEG_LAMPORTS`. A crank on leg 5 or 6 is
    /// at most 0.25% of the pool's SOL depth and at least half of the smaller of that
    /// cap and what the slot may spend (all it is owed for leg 5, half for leg 6).
    ///
    /// Leg 6: the swap must deliver the SHARP to the lp address's SHARP account.
    /// `amount_in` may be at most half of what the slot is owed; the program then wraps
    /// the SOL that pairs with the SHARP now waiting (at the price this swap paid) into
    /// the lp address's wrapped SOL account. `lp_add` puts both into the pool.
    /// `swap_data` is that instruction's data. The swap must spend exactly `amount_in`
    /// of wrapped SOL from the vault's wrapped SOL account.
    pub fn crank<'info>(
        ctx: Context<'info, Crank<'info>>,
        leg: u8,
        amount_in: u64,
        min_out: u64,
        swap_data: Vec<u8>,
    ) -> Result<()> {
        let leg = leg as usize;
        require!(leg < SLOTS, VaultError::BadLeg);
        let is_burn = leg == BURN_SLOT;
        let is_lp = leg == LP_SLOT;
        let is_pool = is_burn || is_lp;
        let lp_key = ctx.accounts.vault.lp;
        let vault_key = ctx.accounts.vault.key();
        let vault_ai = ctx.accounts.vault.to_account_info();

        // 1. Split SOL that has arrived since the last crank: 20% to each leg.
        let rent = Rent::get()?.minimum_balance(vault_ai.data_len());
        let pending = vault_ai.lamports().saturating_sub(rent);
        {
            let v = &mut ctx.accounts.vault;
            let tracked: u64 = v.owed.iter().sum();
            let fresh = pending.saturating_sub(tracked);
            let to_burn = (fresh as u128 * v.burn_bps as u128 / BPS) as u64;
            let to_lp = (fresh as u128 * v.lp_bps as u128 / BPS) as u64;
            let share = (fresh - to_burn - to_lp) / LEGS as u64;
            if share > 0 || to_burn > 0 || to_lp > 0 {
                for o in v.owed[..LEGS].iter_mut() {
                    *o = o.checked_add(share).ok_or(VaultError::Overflow)?;
                }
                v.owed[BURN_SLOT] = v.owed[BURN_SLOT].checked_add(to_burn).ok_or(VaultError::Overflow)?;
                v.owed[LP_SLOT] = v.owed[LP_SLOT].checked_add(to_lp).ok_or(VaultError::Overflow)?;
            }
            let least = if is_pool { MIN_POOL_LAMPORTS } else { MIN_LEG_LAMPORTS };
            require!(amount_in >= least, VaultError::TooSmall);
            require!(amount_in <= v.owed[leg], VaultError::NotOwed);
            // Liquidity slot: at most half is swapped, the rest is there to pair with it.
            require!(!is_lp || amount_in as u128 * 2 <= v.owed[leg] as u128, VaultError::NotOwed);
        }

        // 2. The vault's own token accounts, checked by address.
        let rem = ctx.remaining_accounts;
        //    Layout after the five leg accounts: [LEGS] the vault's SHARP account on
        //    every crank; burn: [LEGS+1] SHARP mint, [LEGS+2] pool; liquidity slot:
        //    [LEGS+1] lp SHARP, [LEGS+2] lp wrapped SOL, [LEGS+3] pool.
        let fixed = if is_lp { LEGS + 4 } else if is_burn { LEGS + 3 } else { LEGS + 1 };
        require!(rem.len() >= fixed, VaultError::BadAccounts);
        let (vaults, swap_accounts) = rem.split_at(fixed);
        let sharp_mint = ctx.accounts.vault.sharp_mint;
        // The vault's own SHARP account is checked on every crank, like the leg
        // accounts: still the vault's alone before and after the swap, nothing taken.
        let own_sharp = &vaults[LEGS];
        require_keys_eq!(
            own_sharp.key(),
            get_associated_token_address_with_program_id(&vault_key, &sharp_mint, &token::ID),
            VaultError::BadVault
        );
        // Only the buy and burn needs it to exist. If it was never created, the other
        // slots still run, and it is checked after the swap if it exists by then.
        let own_sharp_existed = is_burn || !own_sharp.data_is_empty();
        let own_sharp_before =
            if own_sharp_existed { checked_account(own_sharp, &token::ID, &vault_key, &sharp_mint)? } else { 0 };
        // Only read when `is_lp`; the `min` keeps the index in range on the other slots.
        let (lp_sharp_ai, lp_wsol_ai) = (&vaults[(LEGS + 1).min(fixed - 1)], &vaults[(LEGS + 2).min(fixed - 1)]);
        let sharp_before = if is_burn {
            require_keys_eq!(vaults[LEGS + 1].key(), sharp_mint, VaultError::BadMint);
            own_sharp_before
        } else if is_lp {
            require_keys_eq!(
                lp_sharp_ai.key(),
                get_associated_token_address_with_program_id(&lp_key, &sharp_mint, &token::ID),
                VaultError::BadVault
            );
            require_keys_eq!(
                lp_wsol_ai.key(),
                get_associated_token_address_with_program_id(&lp_key, &WSOL_MINT, &token::ID),
                VaultError::BadVault
            );
            checked_account(lp_sharp_ai, &token::ID, &lp_key, &sharp_mint)?
        } else {
            0
        };
        let lp_wsol_before = if is_lp { checked_account(lp_wsol_ai, &token::ID, &lp_key, &WSOL_MINT)? } else { 0 };
        let mut before = [0u64; LEGS];
        {
            let v = &ctx.accounts.vault;
            for i in 0..LEGS {
                let want = get_associated_token_address_with_program_id(
                    &vault_key,
                    &v.mints[i],
                    &v.token_programs[i],
                );
                require_keys_eq!(vaults[i].key(), want, VaultError::BadVault);
                before[i] = checked_account(&vaults[i], &v.token_programs[i], &vault_key, &v.mints[i])?;
            }
        }
        // Burn and liquidity slots: the pool's own price and depth, read before the swap.
        let pool_floor = if is_pool {
            let v = &ctx.accounts.vault;
            let pool = &vaults[fixed - 1];
            require_keys_eq!(pool.key(), v.pool, VaultError::BadPosition);
            require_keys_eq!(*pool.owner, CP_AMM_ID, VaultError::BadPosition);
            let (sqrt_price, liquidity) = {
                let d = pool.try_borrow_data()?;
                (read_u128(&d, POOL_SQRT_PRICE_OFFSET)?, read_u128(&d, POOL_LIQUIDITY_OFFSET)?)
            };
            // SOL depth of the pool at its current price: liquidity * sqrt_price / 2^128.
            let depth = mul_shr128(liquidity, sqrt_price);
            let cap = depth.saturating_mul(POOL_CRANK_CAP_BPS) / BPS;
            require!(amount_in as u128 <= cap, VaultError::TooBig);
            require!(
                Clock::get()?.slot >= v.pool_crank_slot.saturating_add(POOL_COOLDOWN_SLOTS),
                VaultError::TooSoon
            );
            // A crank starts the cooldown both slots share, so it has to be worth one:
            // at least half of the largest crank this slot could make right now (what
            // it may spend, or the cap, whichever is smaller). A dust crank is refused.
            let may_spend = if is_lp { v.owed[leg] / 2 } else { v.owed[leg] } as u128;
            require!(
                (amount_in as u128).checked_mul(2).ok_or(VaultError::Overflow)? >= may_spend.min(cap),
                VaultError::TooSmall
            );
            scale(pool_rate(sqrt_price)?, BPS - POOL_TOLERANCE_BPS)
        } else {
            0
        };
        let wsol_ai = ctx.accounts.wsol_vault.to_account_info();
        require_keys_eq!(
            wsol_ai.key(),
            get_associated_token_address_with_program_id(&vault_key, &WSOL_MINT, &token::ID),
            VaultError::BadVault
        );
        let wsol_before = checked_account(&wsol_ai, &token::ID, &vault_key, &WSOL_MINT)?;

        // 3. Wrap exactly `amount_in`. The vault holds data, so its lamports are moved
        //    directly. The runtime only learns of a direct move for accounts that are
        //    passed to the next CPI, so a zero-lamport system transfer carries both the
        //    vault and its wrapped SOL account, then the token program syncs the balance.
        let cranker_ai = ctx.accounts.cranker.to_account_info();
        let system_ai = ctx.accounts.system_program.to_account_info();
        wrap(&vault_ai, &wsol_ai, &cranker_ai, &system_ai, amount_in)?;

        // 4. One CPI into the whitelisted swap program. The vault signs as the owner of
        //    its token accounts and for nothing else. No other signature is passed on:
        //    not the cranker's, whatever the transaction around this carries.
        require_keys_eq!(ctx.accounts.swap_program.key(), SWAP_PROGRAM_ID, VaultError::BadSwapProgram);
        require!(ctx.accounts.swap_program.executable, VaultError::BadSwapProgram);
        let metas: Vec<AccountMeta> = swap_accounts
            .iter()
            .map(|a| AccountMeta {
                pubkey: a.key(),
                is_signer: a.key() == vault_key,
                is_writable: a.is_writable,
            })
            .collect();
        let ix = Instruction { program_id: SWAP_PROGRAM_ID, accounts: metas, data: swap_data };
        let mut infos: Vec<AccountInfo> = swap_accounts.to_vec();
        infos.push(vault_ai.clone());
        infos.push(ctx.accounts.swap_program.to_account_info());
        let bump = ctx.accounts.vault.bump;
        invoke_signed(&ix, &infos, &[&[VAULT_SEED, sharp_mint.as_ref(), &[bump]]])?;

        // 5. What the swap did. Exactly `amount_in` wrapped SOL left, no other vault
        //    account lost anything, every account is still the vault's alone.
        let wsol_after = checked_account(&wsol_ai, &token::ID, &vault_key, &WSOL_MINT)?;
        require!(wsol_after == wsol_before, VaultError::WrongSpend);
        let mut out = 0u64;
        {
            let v = &ctx.accounts.vault;
            for i in 0..LEGS {
                let after = checked_account(&vaults[i], &v.token_programs[i], &vault_key, &v.mints[i])?;
                require!(after >= before[i], VaultError::VaultTampered);
                if i == leg {
                    out = after - before[i];
                }
            }
        }
        if own_sharp_existed || !own_sharp.data_is_empty() {
            let after = checked_account(own_sharp, &token::ID, &vault_key, &sharp_mint)?;
            require!(after >= own_sharp_before, VaultError::VaultTampered);
            if is_burn {
                out = after - sharp_before;
            }
        }
        let mut lp_sharp = 0u64;
        let mut lp_wsol = 0u64;
        if is_lp {
            lp_sharp = checked_account(lp_sharp_ai, &token::ID, &lp_key, &sharp_mint)?;
            require!(lp_sharp >= sharp_before, VaultError::VaultTampered);
            out = lp_sharp - sharp_before;
            lp_wsol = checked_account(lp_wsol_ai, &token::ID, &lp_key, &WSOL_MINT)?;
            require!(lp_wsol >= lp_wsol_before, VaultError::VaultTampered);
        }
        require!(out > 0 && out >= min_out, VaultError::MinOut);

        // 6. Price floor and bookkeeping.
        let now = Clock::get()?.unix_timestamp;
        let rate = (out as u128)
            .checked_mul(RATE_SCALE)
            .ok_or(VaultError::Overflow)?
            / amount_in as u128;
        let v = &mut ctx.accounts.vault;
        if is_pool {
            require!(rate >= pool_floor, VaultError::BelowFloor);
            v.pool_crank_slot = Clock::get()?.slot;
        } else {
            let anchor = v.ref_rate[leg];
            let reference = decayed_rate(anchor, v.ref_time[leg], now);
            require!(rate >= floor_of(reference), VaultError::BelowFloor);
            // Every stock crank is at least REF_MIN_LAMPORTS (MIN_LEG_LAMPORTS is the
            // same number), so every one that beats the loosened reference tightens the
            // floor. The size test stays here in case the two constants ever differ.
            if rate > reference && amount_in >= REF_MIN_LAMPORTS {
                if rate >= anchor {
                    if rate > anchor && now.saturating_sub(v.raise_time[leg]) >= RAISE_GAP_SECS {
                        v.ref_rate[leg] = rate.min(scale(anchor, BPS + MAX_RAISE_BPS));
                        v.raise_time[leg] = now;
                    }
                    v.ref_time[leg] = now;
                } else {
                    // Paid between the loosened reference and the stored one: the stored
                    // reference stays, the loosening is wound back to the price just paid.
                    let lost_bps = (anchor - rate) / (anchor / BPS).max(1) + 1;
                    v.ref_time[leg] = now.saturating_sub(secs_for_loss(lost_bps));
                }
            }
        }
        v.owed[leg] = v.owed[leg].checked_sub(amount_in).ok_or(VaultError::Overflow)?;
        emit!(Cranked { leg: leg as u8, lamports: amount_in, tokens: out, rate });

        // 7. Buy and burn: everything in the vault's SHARP account is burned now.
        if is_burn {
            let all = sharp_before.checked_add(out).ok_or(VaultError::Overflow)?;
            v.burned = v.burned.checked_add(all).ok_or(VaultError::Overflow)?;
            let total = v.burned;
            token::burn(
                CpiContext::new_with_signer(
                    token::ID,
                    token::Burn {
                        mint: vaults[LEGS + 1].clone(),
                        from: vaults[LEGS].clone(),
                        authority: vault_ai.clone(),
                    },
                    &[&[VAULT_SEED, sharp_mint.as_ref(), &[bump]]],
                ),
                all,
            )?;
            emit!(Burned { lamports: amount_in, tokens: all, total_burned: total });
        }

        // 8. Liquidity slot: wrap the SOL that pairs with the SHARP now waiting in the lp
        //    address's account, valued at the price this swap just paid, less what is
        //    already wrapped there. Never more than the slot still has.
        if is_lp {
            let need = lp_sharp as u128 * amount_in as u128 / out as u128;
            let pair = need.saturating_sub(lp_wsol as u128).min(v.owed[leg] as u128) as u64;
            if pair > 0 {
                v.owed[leg] = v.owed[leg].checked_sub(pair).ok_or(VaultError::Overflow)?;
                wrap(&vault_ai, lp_wsol_ai, &cranker_ai, &system_ai, pair)?;
            }
            emit!(LpFunded { lamports_swapped: amount_in, tokens: out, lamports_paired: pair });
        }
        Ok(())
    }

    /// Liquidity slot, second step (anyone): add `liquidity_delta` of pool liquidity to
    /// a position the lp address owns, paid from the lp address's SHARP and wrapped SOL
    /// accounts, and lock it permanently in the same instruction. The pool program
    /// decides how much of each token that liquidity takes at the pool's current price
    /// and refuses if the accounts hold less; whatever is left stays for the next call.
    /// Nothing can leave those two accounts any other way.
    ///
    /// A call starts the cooldown for the next add, so it has to be worth one: it must
    /// add at least half of the cap, or take at least half of what waits in one of the
    /// two accounts (the pool takes both tokens in a fixed proportion, so that is half
    /// of everything the accounts can pay for). The amounts are the pool program's own,
    /// read from the accounts after the add; nothing the caller says is relied on.
    pub fn lp_add(ctx: Context<LpAdd>, liquidity_delta: u128) -> Result<()> {
        require!(liquidity_delta > 0, VaultError::ZeroAmount);
        let sharp_mint = ctx.accounts.vault.sharp_mint;
        let lp_key = ctx.accounts.lp.key();
        let lp_bump = ctx.accounts.vault.lp_bump;
        let seeds: &[&[u8]] = &[LP_SEED, sharp_mint.as_ref(), &[lp_bump]];
        let a = ctx.accounts.lp_sharp.to_account_info();
        let b = ctx.accounts.lp_wsol.to_account_info();
        require_keys_eq!(a.key(), get_associated_token_address_with_program_id(&lp_key, &sharp_mint, &token::ID), VaultError::BadVault);
        require_keys_eq!(b.key(), get_associated_token_address_with_program_id(&lp_key, &WSOL_MINT, &token::ID), VaultError::BadVault);
        let max_a = checked_account(&a, &token::ID, &lp_key, &sharp_mint)?;
        let max_b = checked_account(&b, &token::ID, &lp_key, &WSOL_MINT)?;
        let pool = ctx.accounts.pool.to_account_info();
        let position = ctx.accounts.position.to_account_info();
        let nft = ctx.accounts.position_nft_account.to_account_info();
        let lp = ctx.accounts.lp.to_account_info();
        let ev = ctx.accounts.event_authority.to_account_info();
        let amm = ctx.accounts.cp_amm_program.to_account_info();
        let tp = ctx.accounts.token_program.to_account_info();
        position_in_pool(&position, &pool.key())?;

        let add_cap;
        // Small steps, spaced out: one call adds at most 0.5% of the pool's liquidity.
        // Adding at a price someone has just pushed costs the position only a
        // second-order amount, and at this size less than the pusher pays in pool fees.
        {
            require_keys_eq!(*pool.owner, CP_AMM_ID, VaultError::BadPosition);
            let liquidity = read_u128(&pool.try_borrow_data()?, POOL_LIQUIDITY_OFFSET)?;
            let cap = liquidity / BPS * LP_ADD_CAP_BPS;
            require!(liquidity_delta <= cap, VaultError::TooBig);
            add_cap = cap;
            let slot = Clock::get()?.slot;
            let v = &mut ctx.accounts.vault;
            require!(slot >= v.lp_add_slot.saturating_add(POOL_COOLDOWN_SLOTS), VaultError::TooSoon);
            v.lp_add_slot = slot;
        }

        let mut data = IX_ADD_LIQUIDITY.to_vec();
        data.extend_from_slice(&liquidity_delta.to_le_bytes());
        data.extend_from_slice(&max_a.to_le_bytes());
        data.extend_from_slice(&max_b.to_le_bytes());
        let add = Instruction {
            program_id: CP_AMM_ID,
            accounts: vec![
                AccountMeta::new(pool.key(), false),
                AccountMeta::new(position.key(), false),
                AccountMeta::new(a.key(), false),
                AccountMeta::new(b.key(), false),
                AccountMeta::new(ctx.accounts.token_a_vault.key(), false),
                AccountMeta::new(ctx.accounts.token_b_vault.key(), false),
                AccountMeta::new_readonly(sharp_mint, false),
                AccountMeta::new_readonly(WSOL_MINT, false),
                AccountMeta::new_readonly(nft.key(), false),
                AccountMeta::new_readonly(lp_key, true),
                AccountMeta::new_readonly(token::ID, false),
                AccountMeta::new_readonly(token::ID, false),
                AccountMeta::new_readonly(ev.key(), false),
                AccountMeta::new_readonly(CP_AMM_ID, false),
            ],
            data,
        };
        invoke_signed(
            &add,
            &[
                pool.clone(),
                position.clone(),
                a.clone(),
                b.clone(),
                ctx.accounts.token_a_vault.to_account_info(),
                ctx.accounts.token_b_vault.to_account_info(),
                ctx.accounts.sharp_mint.to_account_info(),
                ctx.accounts.wsol_mint.to_account_info(),
                nft.clone(),
                lp.clone(),
                tp,
                ev.clone(),
                amm.clone(),
            ],
            &[seeds],
        )?;

        let mut data = IX_PERMANENT_LOCK.to_vec();
        data.extend_from_slice(&liquidity_delta.to_le_bytes());
        let lock = Instruction {
            program_id: CP_AMM_ID,
            accounts: vec![
                AccountMeta::new(pool.key(), false),
                AccountMeta::new(position.key(), false),
                AccountMeta::new_readonly(nft.key(), false),
                AccountMeta::new_readonly(lp_key, true),
                AccountMeta::new_readonly(ev.key(), false),
                AccountMeta::new_readonly(CP_AMM_ID, false),
            ],
            data,
        };
        invoke_signed(&lock, &[pool.clone(), position.clone(), nft, lp, ev, amm], &[seeds])?;

        // Everything in the position is locked, and the two accounts are still the lp
        // address's alone.
        let (unlocked, vested) = {
            let d = position.try_borrow_data()?;
            (read_u128(&d, 152)?, read_u128(&d, 168)?)
        };
        require!(unlocked == 0 && vested == 0, VaultError::NotLocked);
        let left_a = checked_account(&a, &token::ID, &lp_key, &sharp_mint)?;
        let left_b = checked_account(&b, &token::ID, &lp_key, &WSOL_MINT)?;
        let used_a = max_a.checked_sub(left_a).ok_or(VaultError::VaultTampered)?;
        let used_b = max_b.checked_sub(left_b).ok_or(VaultError::VaultTampered)?;
        // Not a dust add: at least half of the cap, or at least half of what one of the
        // two accounts held went into the pool.
        require!(
            liquidity_delta >= add_cap - add_cap / 2
                || (used_a > 0 && used_a as u128 * 2 >= max_a as u128)
                || (used_b > 0 && used_b as u128 * 2 >= max_b as u128),
            VaultError::TooSmall
        );
        let v = &mut ctx.accounts.vault;
        v.lp_liquidity = v.lp_liquidity.checked_add(liquidity_delta).ok_or(VaultError::Overflow)?;
        emit!(LpAdded {
            liquidity: liquidity_delta,
            tokens: used_a,
            lamports: used_b,
            total_liquidity: v.lp_liquidity,
        });
        Ok(())
    }

    /// Anyone: claim the fees of a position the lp address owns (the one `lp_add` fills,
    /// and the launch position once its NFT has been handed to the lp address) and move
    /// them into the vault as plain SOL. They are split like any other SOL at the next crank. The
    /// caller fronts the rent of a temporary wrapped SOL account and gets it back in the
    /// same instruction.
    pub fn claim_lp_fees(ctx: Context<ClaimLpFees>) -> Result<()> {
        let sharp_mint = ctx.accounts.vault.sharp_mint;
        let lp_key = ctx.accounts.lp.key();
        let lp_bump = ctx.accounts.vault.lp_bump;
        let seeds: &[&[u8]] = &[LP_SEED, sharp_mint.as_ref(), &[lp_bump]];
        let a = ctx.accounts.lp_sharp.to_account_info();
        require_keys_eq!(a.key(), get_associated_token_address_with_program_id(&lp_key, &sharp_mint, &token::ID), VaultError::BadVault);
        let fee = ctx.accounts.fee_account.to_account_info();
        let pool = ctx.accounts.pool.to_account_info();
        let position = ctx.accounts.position.to_account_info();
        position_in_pool(&position, &pool.key())?;
        let lp = ctx.accounts.lp.to_account_info();
        let vault_ai = ctx.accounts.vault.to_account_info();

        let claim = Instruction {
            program_id: CP_AMM_ID,
            accounts: vec![
                AccountMeta::new_readonly(CP_AMM_AUTHORITY, false),
                AccountMeta::new_readonly(pool.key(), false),
                AccountMeta::new(position.key(), false),
                AccountMeta::new(a.key(), false),
                AccountMeta::new(fee.key(), false),
                AccountMeta::new(ctx.accounts.token_a_vault.key(), false),
                AccountMeta::new(ctx.accounts.token_b_vault.key(), false),
                AccountMeta::new_readonly(sharp_mint, false),
                AccountMeta::new_readonly(WSOL_MINT, false),
                AccountMeta::new_readonly(ctx.accounts.position_nft_account.key(), false),
                AccountMeta::new_readonly(lp_key, true),
                AccountMeta::new_readonly(token::ID, false),
                AccountMeta::new_readonly(token::ID, false),
                AccountMeta::new_readonly(ctx.accounts.event_authority.key(), false),
                AccountMeta::new_readonly(CP_AMM_ID, false),
            ],
            data: IX_CLAIM_POSITION_FEE.to_vec(),
        };
        invoke_signed(
            &claim,
            &[
                ctx.accounts.pool_authority.to_account_info(),
                pool,
                position,
                a,
                fee.clone(),
                ctx.accounts.token_a_vault.to_account_info(),
                ctx.accounts.token_b_vault.to_account_info(),
                ctx.accounts.sharp_mint.to_account_info(),
                ctx.accounts.wsol_mint.to_account_info(),
                ctx.accounts.position_nft_account.to_account_info(),
                lp.clone(),
                ctx.accounts.token_program.to_account_info(),
                ctx.accounts.event_authority.to_account_info(),
                ctx.accounts.cp_amm_program.to_account_info(),
            ],
            &[seeds],
        )?;

        // Unwrap: closing the temporary account sends its fees and its rent to the vault.
        // The rent part goes back to the caller, so the vault gains exactly the fees.
        let before = vault_ai.lamports();
        token::close_account(CpiContext::new_with_signer(
            token::ID,
            token::CloseAccount { account: fee, destination: vault_ai.clone(), authority: lp },
            &[seeds],
        ))?;
        let got = vault_ai.lamports().saturating_sub(before);
        let rent = Rent::get()?.minimum_balance(TOKEN_ACCOUNT_LEN).min(got);
        vault_ai.sub_lamports(rent)?;
        ctx.accounts.caller.to_account_info().add_lamports(rent)?;
        emit!(LpFeesClaimed { lamports: got - rent });
        Ok(())
    }

    /// Burn `amount` base units of SHARP and receive that share of the vault.
    /// The locked liquidity position and the lp address's two accounts are not part of
    /// the vault's payout: redeem never touches them.
    ///
    /// Remaining accounts, three per leg in order: [component mint, caller's token
    /// account, vault token account], then the component token program(s), then any
    /// extra accounts a component's transfer hook needs (passed on to every Token-2022
    /// transfer, never as signers).
    /// `skip_mask` bit i set = give up leg i (use only if that token cannot be moved,
    /// for example while its issuer has it paused). A skipped share stays in the vault.
    pub fn redeem<'info>(ctx: Context<'info, Redeem<'info>>, amount: u64, skip_mask: u8) -> Result<()> {
        require!(amount > 0, VaultError::ZeroAmount);
        let supply = ctx.accounts.sharp_mint.supply;
        require!(amount <= supply, VaultError::ZeroAmount);
        // The haircut stays in the vault for the holders who remain. Nobody is paid it.
        // The last holder out (supply goes to zero) is paid in full.
        let fee_bps = if amount == supply { 0 } else { ctx.accounts.vault.redeem_fee_bps as u128 };
        let rem = ctx.remaining_accounts;
        require!(rem.len() >= LEGS * 3, VaultError::BadAccounts);
        let extras = &rem[LEGS * 3..];

        token_interface::burn(
            CpiContext::new(
                ctx.accounts.sharp_token_program.key(),
                Burn {
                    mint: ctx.accounts.sharp_mint.to_account_info(),
                    from: ctx.accounts.user_sharp.to_account_info(),
                    authority: ctx.accounts.user.to_account_info(),
                },
            ),
            amount,
        )?;

        let vault_key = ctx.accounts.vault.key();
        let sharp_mint = ctx.accounts.vault.sharp_mint;
        let bump = ctx.accounts.vault.bump;
        let seeds: &[&[u8]] = &[VAULT_SEED, sharp_mint.as_ref(), &[bump]];
        let mut paid = [0u64; LEGS];
        for i in 0..LEGS {
            if skip_mask & (1 << i) != 0 {
                continue;
            }
            let v = &ctx.accounts.vault;
            let (mint_ai, user_ai, vault_ai) = (&rem[i * 3], &rem[i * 3 + 1], &rem[i * 3 + 2]);
            require_keys_eq!(mint_ai.key(), v.mints[i], VaultError::BadMint);
            require_keys_eq!(*mint_ai.owner, v.token_programs[i], VaultError::BadMint);
            let want = get_associated_token_address_with_program_id(&vault_key, &v.mints[i], &v.token_programs[i]);
            require_keys_eq!(vault_ai.key(), want, VaultError::BadVault);
            let decimals = {
                let data = mint_ai.try_borrow_data()?;
                Mint::try_deserialize(&mut &data[..])?.decimals
            };
            // A vault token account that was never created holds nothing.
            if vault_ai.data_is_empty() {
                continue;
            }
            let held = {
                let data = vault_ai.try_borrow_data()?;
                TokenAccount::try_deserialize(&mut &data[..])?.amount
            };
            // Round down: the vault never pays out more than the share.
            let out = less_fee(share_floor(held, amount, supply)?, fee_bps);
            if out == 0 {
                continue;
            }
            // transfer_checked, built by hand so extra accounts can ride along for a
            // transfer hook. Only the vault signs.
            let program = v.token_programs[i];
            let mut data = vec![12u8];
            data.extend_from_slice(&out.to_le_bytes());
            data.push(decimals);
            let mut metas = vec![
                AccountMeta::new(vault_ai.key(), false),
                AccountMeta::new_readonly(mint_ai.key(), false),
                AccountMeta::new(user_ai.key(), false),
                AccountMeta::new_readonly(vault_key, true),
            ];
            let mut infos = vec![
                vault_ai.clone(),
                mint_ai.clone(),
                user_ai.clone(),
                ctx.accounts.vault.to_account_info(),
            ];
            if program == anchor_spl::token_2022::ID {
                for e in extras {
                    if e.key() == vault_key || v.token_programs.contains(e.key) {
                        continue;
                    }
                    metas.push(AccountMeta { pubkey: e.key(), is_signer: false, is_writable: e.is_writable });
                    infos.push(e.clone());
                }
            }
            for e in extras {
                if e.key() == program {
                    infos.push(e.clone());
                }
            }
            invoke_signed(&Instruction { program_id: program, accounts: metas, data }, &infos, &[seeds])?;
            paid[i] = out;
        }

        // SOL that has not been swapped yet is shared the same way. Done last, after
        // every CPI.
        let vault_ai = ctx.accounts.vault.to_account_info();
        let rent = Rent::get()?.minimum_balance(vault_ai.data_len());
        let pending = vault_ai.lamports().saturating_sub(rent);
        let sol_out = less_fee(share_floor(pending, amount, supply)?, fee_bps);
        {
            let v = &mut ctx.accounts.vault;
            for o in v.owed.iter_mut() {
                // Round the reduction up so the legs never claim more SOL than is left.
                let cut = ((*o as u128 * amount as u128 + supply as u128 - 1) / supply as u128) as u64;
                *o -= cut.min(*o);
            }
        }
        if sol_out > 0 {
            vault_ai.sub_lamports(sol_out)?;
            ctx.accounts.user.to_account_info().add_lamports(sol_out)?;
        }
        emit!(Redeemed { user: ctx.accounts.user.key(), amount, tokens: paid, lamports: sol_out });
        Ok(())
    }
}

/// `x * bps / 10_000` without overflow.
pub fn scale(x: u128, bps: u128) -> u128 {
    (x / BPS).saturating_mul(bps).saturating_add(x % BPS * bps / BPS)
}

/// Seconds of fast loosening: 20 hours.
const FAST_SECS: u128 = MAX_DECAY_BPS * 3600 / DECAY_BPS_PER_HOUR;

/// A stock leg's reference after loosening since `since`: 0.5% per hour for the first
/// 20 hours (10%), then 2% per day, never more than `MAX_TOTAL_DECAY_BPS` in total.
pub fn decayed_rate(reference: u128, since: i64, now: i64) -> u128 {
    let secs = now.saturating_sub(since).max(0) as u128;
    let full = BPS * 3600;
    // Loss in units of one basis point times 3600.
    let fast = DECAY_BPS_PER_HOUR * secs.min(FAST_SECS);
    let slow = SLOW_DECAY_BPS_PER_DAY.saturating_mul(secs.saturating_sub(FAST_SECS)) / 24;
    let lost = fast.saturating_add(slow).min(MAX_TOTAL_DECAY_BPS * 3600);
    reference / full * (full - lost) + reference % full * (full - lost) / full
}

/// How long the loosening takes to reach `lost_bps`: the inverse of `decayed_rate`.
pub fn secs_for_loss(lost_bps: u128) -> i64 {
    let lost_bps = lost_bps.min(MAX_TOTAL_DECAY_BPS);
    let secs = if lost_bps <= MAX_DECAY_BPS || SLOW_DECAY_BPS_PER_DAY == 0 {
        lost_bps.min(MAX_DECAY_BPS) * 3600 / DECAY_BPS_PER_HOUR
    } else {
        FAST_SECS + (lost_bps - MAX_DECAY_BPS) * 86_400 / SLOW_DECAY_BPS_PER_DAY
    };
    secs as i64
}

/// Lowest rate a stock leg crank may execute at, given the (already loosened) reference.
pub fn floor_of(reference: u128) -> u128 {
    scale(reference, BPS - TOLERANCE_BPS)
}

/// SHARP base units per lamport (times RATE_SCALE) at a pool sqrt price. The pool's
/// price is lamports per SHARP base unit, stored as a Q64.64 square root.
pub fn pool_rate(sqrt_price: u128) -> Result<u128> {
    require!(sqrt_price > 0, VaultError::BadPosition);
    // RATE_SCALE * 2^128 / sqrt_price^2, in two divisions so it stays inside a u128.
    let a = (RATE_SCALE << 64) / sqrt_price;
    Ok(a.checked_mul(1u128 << 64).ok_or(error!(VaultError::Overflow))? / sqrt_price)
}

/// `a * b / 2^128` (the high half of the 256-bit product).
pub fn mul_shr128(a: u128, b: u128) -> u128 {
    let m = u64::MAX as u128;
    let (a1, a0, b1, b0) = (a >> 64, a & m, b >> 64, b & m);
    let mid = (a0 * b0 >> 64) + (a1 * b0 & m) + (a0 * b1 & m);
    a1 * b1 + (a1 * b0 >> 64) + (a0 * b1 >> 64) + (mid >> 64)
}

const TOKEN_ACCOUNT_LEN: usize = 165;

/// Moves `amount` lamports from the vault into a wrapped SOL account. The vault holds
/// data, so its lamports are moved directly. The runtime only learns of a direct move
/// for accounts that are passed to the next CPI, so a zero-lamport system transfer
/// carries both accounts, then the token program syncs the wrapped balance.
fn wrap<'info>(
    vault_ai: &AccountInfo<'info>,
    wsol_ai: &AccountInfo<'info>,
    cranker_ai: &AccountInfo<'info>,
    system_ai: &AccountInfo<'info>,
    amount: u64,
) -> Result<()> {
    vault_ai.sub_lamports(amount)?;
    wsol_ai.add_lamports(amount)?;
    let mut touch = anchor_lang::solana_program::system_instruction::transfer(cranker_ai.key, wsol_ai.key, 0);
    touch.accounts.push(AccountMeta::new_readonly(*vault_ai.key, false));
    invoke(&touch, &[cranker_ai.clone(), wsol_ai.clone(), vault_ai.clone(), system_ai.clone()])?;
    token::sync_native(CpiContext::new(token::ID, token::SyncNative { account: wsol_ai.clone() }))?;
    Ok(())
}

fn read_u128(data: &[u8], at: usize) -> Result<u128> {
    let b = data.get(at..at + 16).ok_or(VaultError::BadPosition)?;
    Ok(u128::from_le_bytes(b.try_into().unwrap()))
}

/// The position must be a Meteora DAMM v2 position in the vault's one pool. (That the
/// lp address owns it is enforced by the pool program: it requires the owner of the
/// position's NFT account to sign, and only the lp address signs.)
fn position_in_pool(position: &AccountInfo, pool: &Pubkey) -> Result<()> {
    require_keys_eq!(*position.owner, CP_AMM_ID, VaultError::BadPosition);
    let d = position.try_borrow_data()?;
    require!(d.len() >= 200 && d[8..40] == pool.to_bytes(), VaultError::BadPosition);
    Ok(())
}

fn share_floor(held: u64, amount: u64, supply: u64) -> Result<u64> {
    let p = (held as u128).checked_mul(amount as u128).ok_or(VaultError::Overflow)?;
    Ok((p / supply as u128) as u64)
}

/// `x` less the redeem haircut, rounded down.
fn less_fee(x: u64, fee_bps: u128) -> u64 {
    (x as u128 * (BPS - fee_bps) / BPS) as u64
}

/// Reads a vault token account and insists it is still the vault's alone. A frozen
/// account is not refused here: a leg whose issuer has frozen it fails in its own swap,
/// and must not stop the other slots from being cranked.
fn checked_account(ai: &AccountInfo, program: &Pubkey, vault: &Pubkey, mint: &Pubkey) -> Result<u64> {
    require_keys_eq!(*ai.owner, *program, VaultError::VaultTampered);
    let data = ai.try_borrow_data()?;
    let t = TokenAccount::try_deserialize(&mut &data[..]).map_err(|_| error!(VaultError::VaultTampered))?;
    require!(
        t.owner == *vault
            && t.mint == *mint
            && Option::<Pubkey>::from(t.delegate).is_none()
            && Option::<Pubkey>::from(t.close_authority).is_none(),
        VaultError::VaultTampered
    );
    Ok(t.amount)
}

#[account]
#[derive(InitSpace)]
pub struct Vault {
    pub sharp_mint: Pubkey,
    pub bump: u8,
    pub mints: [Pubkey; LEGS],
    pub token_programs: [Pubkey; LEGS],
    /// Lamports sitting in the vault that are set aside for each leg's next swap.
    /// Slot 5 is SOL set aside for the buy and burn.
    pub owed: [u64; SLOTS],
    /// Reference rate per stock leg (token base units per lamport, times RATE_SCALE).
    pub ref_rate: [u128; LEGS],
    /// The moment each reference's loosening is counted from (unix seconds).
    pub ref_time: [i64; LEGS],
    /// When each reference was last raised (unix seconds).
    pub raise_time: [i64; LEGS],
    /// Solana slot of the last burn or liquidity slot crank, and of the last `lp_add`.
    pub pool_crank_slot: u64,
    pub lp_add_slot: u64,
    /// Share of incoming SOL that buys and burns SHARP. Set once at initialize.
    pub burn_bps: u16,
    /// Total SHARP base units burned by the buy and burn.
    pub burned: u64,
    /// Haircut on redeem, left in the vault. Set once at initialize.
    pub redeem_fee_bps: u16,
    /// Share of incoming SOL that becomes locked pool liquidity. Set once at initialize.
    pub lp_bps: u16,
    /// The second program address: owns the liquidity position, the SHARP and wrapped
    /// SOL waiting to be added, and nothing else. It never signs a swap.
    pub lp: Pubkey,
    pub lp_bump: u8,
    /// The SHARP/SOL pool on Meteora DAMM v2 (fixed address for this pair).
    pub pool: Pubkey,
    /// Total liquidity added and locked by `lp_add`.
    pub lp_liquidity: u128,
}

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(
        init,
        payer = payer,
        space = 8 + Vault::INIT_SPACE,
        seeds = [VAULT_SEED, sharp_mint.key().as_ref()],
        bump
    )]
    pub vault: Account<'info, Vault>,
    /// The SHARP mint. Its own keypair must sign, so only whoever created the token
    /// can open its vault.
    #[account(signer)]
    pub sharp_mint: InterfaceAccount<'info, Mint>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Crank<'info> {
    /// Anyone. Pays the transaction fee, nothing else.
    #[account(mut)]
    pub cranker: Signer<'info>,
    #[account(mut, seeds = [VAULT_SEED, vault.sharp_mint.as_ref()], bump = vault.bump)]
    pub vault: Account<'info, Vault>,
    /// CHECK: must be the vault's wrapped SOL account; checked in the handler.
    #[account(mut)]
    pub wsol_vault: UncheckedAccount<'info>,
    pub token_program: Program<'info, token::Token>,
    /// CHECK: must equal SWAP_PROGRAM_ID; checked in the handler.
    pub swap_program: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct LpAdd<'info> {
    /// Anyone. Pays the transaction fee, nothing else.
    pub caller: Signer<'info>,
    #[account(mut, seeds = [VAULT_SEED, vault.sharp_mint.as_ref()], bump = vault.bump)]
    pub vault: Account<'info, Vault>,
    /// CHECK: the lp address; signs only the pool program's add and lock.
    #[account(address = vault.lp)]
    pub lp: UncheckedAccount<'info>,
    /// CHECK: the vault's one pool.
    #[account(mut, address = vault.pool)]
    pub pool: UncheckedAccount<'info>,
    /// CHECK: a position in that pool; checked in the handler and by the pool program.
    #[account(mut)]
    pub position: UncheckedAccount<'info>,
    /// CHECK: the position's NFT account; the pool program requires its owner to sign.
    pub position_nft_account: UncheckedAccount<'info>,
    /// CHECK: the lp address's SHARP account; checked in the handler.
    #[account(mut)]
    pub lp_sharp: UncheckedAccount<'info>,
    /// CHECK: the lp address's wrapped SOL account; checked in the handler.
    #[account(mut)]
    pub lp_wsol: UncheckedAccount<'info>,
    /// CHECK: the pool's SHARP vault; checked by the pool program.
    #[account(mut)]
    pub token_a_vault: UncheckedAccount<'info>,
    /// CHECK: the pool's wrapped SOL vault; checked by the pool program.
    #[account(mut)]
    pub token_b_vault: UncheckedAccount<'info>,
    /// CHECK: the SHARP mint.
    #[account(address = vault.sharp_mint)]
    pub sharp_mint: UncheckedAccount<'info>,
    /// CHECK: the wrapped SOL mint.
    #[account(address = WSOL_MINT)]
    pub wsol_mint: UncheckedAccount<'info>,
    pub token_program: Program<'info, token::Token>,
    /// CHECK: the pool program's event authority; checked by the pool program.
    pub event_authority: UncheckedAccount<'info>,
    /// CHECK: Meteora DAMM v2.
    #[account(address = CP_AMM_ID)]
    pub cp_amm_program: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct ClaimLpFees<'info> {
    /// Anyone. Fronts the temporary account's rent and gets it back.
    #[account(mut)]
    pub caller: Signer<'info>,
    #[account(mut, seeds = [VAULT_SEED, vault.sharp_mint.as_ref()], bump = vault.bump)]
    pub vault: Account<'info, Vault>,
    /// CHECK: the lp address; signs only the pool program's claim and the close.
    #[account(address = vault.lp)]
    pub lp: UncheckedAccount<'info>,
    /// Temporary wrapped SOL account for the claimed fees; closed into the vault before
    /// the instruction ends.
    #[account(
        init,
        payer = caller,
        seeds = [FEE_SEED, vault.sharp_mint.as_ref()],
        bump,
        token::mint = wsol_mint,
        token::authority = lp,
        token::token_program = token_program
    )]
    pub fee_account: Account<'info, token::TokenAccount>,
    /// CHECK: the vault's one pool.
    #[account(address = vault.pool)]
    pub pool: UncheckedAccount<'info>,
    /// CHECK: a position in that pool; checked in the handler and by the pool program.
    #[account(mut)]
    pub position: UncheckedAccount<'info>,
    /// CHECK: the position's NFT account; the pool program requires its owner to sign.
    pub position_nft_account: UncheckedAccount<'info>,
    /// CHECK: the lp address's SHARP account; checked in the handler.
    #[account(mut)]
    pub lp_sharp: UncheckedAccount<'info>,
    /// CHECK: the pool's SHARP vault; checked by the pool program.
    #[account(mut)]
    pub token_a_vault: UncheckedAccount<'info>,
    /// CHECK: the pool's wrapped SOL vault; checked by the pool program.
    #[account(mut)]
    pub token_b_vault: UncheckedAccount<'info>,
    /// CHECK: the SHARP mint.
    #[account(address = vault.sharp_mint)]
    pub sharp_mint: UncheckedAccount<'info>,
    #[account(address = WSOL_MINT)]
    pub wsol_mint: Account<'info, token::Mint>,
    /// CHECK: the pool program's authority.
    #[account(address = CP_AMM_AUTHORITY)]
    pub pool_authority: UncheckedAccount<'info>,
    pub token_program: Program<'info, token::Token>,
    pub system_program: Program<'info, System>,
    /// CHECK: the pool program's event authority; checked by the pool program.
    pub event_authority: UncheckedAccount<'info>,
    /// CHECK: Meteora DAMM v2.
    #[account(address = CP_AMM_ID)]
    pub cp_amm_program: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct Redeem<'info> {
    #[account(mut)]
    pub user: Signer<'info>,
    #[account(mut, seeds = [VAULT_SEED, sharp_mint.key().as_ref()], bump = vault.bump, has_one = sharp_mint)]
    pub vault: Account<'info, Vault>,
    #[account(mut, mint::token_program = sharp_token_program)]
    pub sharp_mint: InterfaceAccount<'info, Mint>,
    #[account(mut, token::mint = sharp_mint, token::token_program = sharp_token_program)]
    pub user_sharp: InterfaceAccount<'info, TokenAccount>,
    pub sharp_token_program: Interface<'info, TokenInterface>,
}

#[event]
pub struct Cranked {
    pub leg: u8,
    pub lamports: u64,
    pub tokens: u64,
    pub rate: u128,
}

#[event]
pub struct Burned {
    pub lamports: u64,
    pub tokens: u64,
    pub total_burned: u64,
}

#[event]
pub struct LpFunded {
    pub lamports_swapped: u64,
    pub tokens: u64,
    pub lamports_paired: u64,
}

#[event]
pub struct LpAdded {
    pub liquidity: u128,
    pub tokens: u64,
    pub lamports: u64,
    pub total_liquidity: u128,
}

#[event]
pub struct LpFeesClaimed {
    pub lamports: u64,
}

#[event]
pub struct Redeemed {
    pub user: Pubkey,
    pub amount: u64,
    pub tokens: [u64; LEGS],
    pub lamports: u64,
}

#[error_code]
pub enum VaultError {
    #[msg("wrong number of accounts")]
    BadAccounts,
    #[msg("not one of the vault's component mints")]
    BadMint,
    #[msg("not the vault's token account")]
    BadVault,
    #[msg("SHARP mint must have no mint authority, no freeze authority and a supply")]
    SharpNotFinal,
    #[msg("reference rate must be above zero")]
    ZeroRate,
    #[msg("leg must be 0 to 6")]
    BadLeg,
    #[msg("amount is below the smallest step allowed right now")]
    TooSmall,
    #[msg("amount is more than this leg is owed")]
    NotOwed,
    #[msg("swap program is not the whitelisted one")]
    BadSwapProgram,
    #[msg("the swap did not spend exactly the amount of wrapped SOL")]
    WrongSpend,
    #[msg("a vault account lost tokens or its owner, delegate or close authority changed")]
    VaultTampered,
    #[msg("the vault received less than min_out")]
    MinOut,
    #[msg("the price is below the vault's floor")]
    BelowFloor,
    #[msg("amount must be above zero and no more than the supply")]
    ZeroAmount,
    #[msg("math overflow")]
    Overflow,
    #[msg("burn_bps must be 0 to 5000")]
    BadBurnBps,
    #[msg("redeem_fee_bps must be 0 to 300")]
    BadRedeemFee,
    #[msg("lp_bps must be 0 to 5000 and burn_bps + lp_bps at most 7000")]
    BadLpBps,
    #[msg("not a position in the vault's pool")]
    BadPosition,
    #[msg("the position holds liquidity that is not locked")]
    NotLocked,
    #[msg("amount is more than the pool's depth allows in one step")]
    TooBig,
    #[msg("too soon after the last step on the pool; wait about a minute")]
    TooSoon,
}
