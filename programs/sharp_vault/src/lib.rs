//! SHARP v2 backing vault.
//!
//! SHARP is a plain fixed-supply SPL token. This program holds what backs it:
//! five stock tokens, bought with SOL that anyone may send to the vault address.
//!
//! - `initialize` (once per SHARP mint, must be signed by the mint's own keypair, and
//!   only after the mint authority is gone) fixes the five component mints and a
//!   starting reference rate per leg.
//! - Anyone may send SOL to the vault address with a plain transfer.
//! - `crank` (anyone) splits SOL that has arrived five ways (20% each, tracked per leg
//!   in `owed`), then swaps one leg's SOL into that leg's token with ONE CPI into the
//!   whitelisted swap program. The bought tokens must land in the vault's own token
//!   account, the caller's `min_out` must be met, and the price paid must not be worse
//!   than the on-chain floor (see `floor_rate`).
//! - Optional buy and burn: a share of incoming SOL (`burn_bps`, fixed at initialize,
//!   0 to 5000, no setter) is set aside in slot 5. A crank on slot 5 swaps it for
//!   SHARP into the vault's own SHARP account and burns it in the same instruction.
//! - `redeem` (any holder) burns SHARP and pays the caller that share of everything
//!   the vault holds: the five tokens in kind plus SOL not yet swapped, less a haircut
//!   (`redeem_fee_bps`, fixed at initialize, 0 to 300, no setter) that stays in the
//!   vault for the remaining holders. The last holder out is paid in full.
//! - There is no instruction that lets any key withdraw, pause, change the mints or
//!   change the rules. The only standing power is the program upgrade authority,
//!   which can replace this whole program until it is given up.
//!
//! The program has NO price feed. The floor is built from earlier swaps (and the rate
//! given at initialize), so it limits how bad a single crank can be; it does not prove
//! a crank got the best price.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::{
    instruction::{AccountMeta, Instruction},
    program::{invoke, invoke_signed},
};
use anchor_spl::associated_token::get_associated_token_address_with_program_id;
use anchor_spl::token;
use anchor_spl::token_interface::{self, Burn, Mint, TokenAccount, TokenInterface, TransferChecked};

declare_id!("Bbjpf6sj2SofrBCTEmxMqJyTLMhqfBwJ2WGmd9fzTDX7");

/// security.txt (https://github.com/neodyme-labs/solana-security-txt format), embedded
/// by hand so the build needs no extra crate. Edit SOURCE_CODE before the final build.
#[cfg(not(feature = "no-entrypoint"))]
#[cfg_attr(target_os = "solana", link_section = ".security.txt")]
#[allow(dead_code)]
#[no_mangle]
pub static security_txt: &str = concat!(
    "=======BEGIN SECURITY.TXT V1=======\0",
    "name\0SHARP vault\0",
    "project_url\0https://investwithmeh.io\0",
    "contacts\0link:https://investwithmeh.io\0",
    "policy\0https://investwithmeh.io/sharp-security.txt\0",
    "source_code\0https://github.com/REPLACE_ME/sharp-vault\0",
    "=======END SECURITY.TXT V1=======\0"
);

pub const LEGS: usize = 5;
/// Slot 5 is the buy-and-burn slot (SOL -> SHARP -> burned). Slots 0..5 are the legs.
pub const BURN_SLOT: usize = 5;
pub const SLOTS: usize = 6;
pub const MAX_BURN_BPS: u16 = 5_000;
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
/// A crank may be at most this far below the reference rate (3%).
pub const TOLERANCE_BPS: u128 = 300;
/// The reference rate loosens by this much per hour since it was last raised (0.5%).
pub const DECAY_BPS_PER_HOUR: u128 = 50;
/// One crank can raise the reference rate by at most this much (5%).
pub const MAX_RAISE_BPS: u128 = 500;
/// Smallest swap per crank: 0.01 SOL. Smaller amounts wait for more SOL.
pub const MIN_LEG_LAMPORTS: u64 = 10_000_000;
const BPS: u128 = 10_000;

#[program]
pub mod sharp_vault {
    use super::*;

    /// Remaining accounts: the five component mints, in order.
    /// `ref_rates[5]` is the SHARP per lamport starting rate, used only if `burn_bps > 0`.
    pub fn initialize(ctx: Context<Initialize>, ref_rates: [u128; SLOTS], burn_bps: u16, redeem_fee_bps: u16) -> Result<()> {
        let m = &ctx.accounts.sharp_mint;
        require!(burn_bps <= MAX_BURN_BPS, VaultError::BadBurnBps);
        require!(redeem_fee_bps <= MAX_REDEEM_FEE_BPS, VaultError::BadRedeemFee);
        require!(burn_bps == 0 || ref_rates[BURN_SLOT] > 0, VaultError::ZeroRate);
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
        v.ref_time = [now; SLOTS];
        v.burn_bps = burn_bps;
        v.burned = 0;
        v.redeem_fee_bps = redeem_fee_bps;
        Ok(())
    }

    /// Swap `amount_in` lamports of leg `leg`'s share into that leg's token.
    ///
    /// Remaining accounts: the five vault token accounts in order (writable), then (for
    /// `leg` 5 only, the buy and burn) the vault's SHARP account and the SHARP mint, both
    /// writable, then the accounts of the swap instruction exactly as the swap program
    /// expects them.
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
            let share = (fresh - to_burn) / LEGS as u64;
            if share > 0 || to_burn > 0 {
                for o in v.owed[..LEGS].iter_mut() {
                    *o = o.checked_add(share).ok_or(VaultError::Overflow)?;
                }
                v.owed[BURN_SLOT] = v.owed[BURN_SLOT].checked_add(to_burn).ok_or(VaultError::Overflow)?;
            }
            require!(amount_in >= MIN_LEG_LAMPORTS, VaultError::TooSmall);
            require!(amount_in <= v.owed[leg], VaultError::NotOwed);
        }

        // 2. The vault's own token accounts, checked by address.
        let rem = ctx.remaining_accounts;
        let fixed = if is_burn { LEGS + 2 } else { LEGS };
        require!(rem.len() >= fixed, VaultError::BadAccounts);
        let (vaults, swap_accounts) = rem.split_at(fixed);
        let sharp_before = if is_burn {
            let sharp_mint = ctx.accounts.vault.sharp_mint;
            require_keys_eq!(
                vaults[LEGS].key(),
                get_associated_token_address_with_program_id(&vault_key, &sharp_mint, &token::ID),
                VaultError::BadVault
            );
            require_keys_eq!(vaults[LEGS + 1].key(), sharp_mint, VaultError::BadMint);
            checked_account(&vaults[LEGS], &token::ID, &vault_key, &sharp_mint)?
        } else {
            0
        };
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
        vault_ai.sub_lamports(amount_in)?;
        wsol_ai.add_lamports(amount_in)?;
        let cranker_ai = ctx.accounts.cranker.to_account_info();
        let mut touch = anchor_lang::solana_program::system_instruction::transfer(cranker_ai.key, wsol_ai.key, 0);
        touch.accounts.push(AccountMeta::new_readonly(vault_key, false));
        invoke(
            &touch,
            &[cranker_ai, wsol_ai.clone(), vault_ai.clone(), ctx.accounts.system_program.to_account_info()],
        )?;
        token::sync_native(CpiContext::new(
            ctx.accounts.token_program.key(),
            token::SyncNative { account: wsol_ai.clone() },
        ))?;

        // 4. One CPI into the whitelisted swap program. The vault signs as the owner of
        //    its token accounts and for nothing else.
        require_keys_eq!(ctx.accounts.swap_program.key(), SWAP_PROGRAM_ID, VaultError::BadSwapProgram);
        require!(ctx.accounts.swap_program.executable, VaultError::BadSwapProgram);
        let metas: Vec<AccountMeta> = swap_accounts
            .iter()
            .map(|a| AccountMeta {
                pubkey: a.key(),
                is_signer: a.is_signer || a.key() == vault_key,
                is_writable: a.is_writable,
            })
            .collect();
        let ix = Instruction { program_id: SWAP_PROGRAM_ID, accounts: metas, data: swap_data };
        let mut infos: Vec<AccountInfo> = swap_accounts.to_vec();
        infos.push(vault_ai.clone());
        infos.push(ctx.accounts.swap_program.to_account_info());
        let sharp_mint = ctx.accounts.vault.sharp_mint;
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
        if is_burn {
            let after = checked_account(&vaults[LEGS], &token::ID, &vault_key, &sharp_mint)?;
            require!(after >= sharp_before, VaultError::VaultTampered);
            out = after - sharp_before;
        }
        require!(out > 0 && out >= min_out, VaultError::MinOut);

        // 6. Price floor and bookkeeping.
        let now = Clock::get()?.unix_timestamp;
        let rate = (out as u128)
            .checked_mul(RATE_SCALE)
            .ok_or(VaultError::Overflow)?
            / amount_in as u128;
        let v = &mut ctx.accounts.vault;
        let reference = decayed_rate(v.ref_rate[leg], v.ref_time[leg], now);
        require!(rate >= floor_of(reference), VaultError::BelowFloor);
        if rate > reference {
            let cap = reference.saturating_mul(BPS + MAX_RAISE_BPS) / BPS;
            v.ref_rate[leg] = if reference == 0 { rate } else { rate.min(cap) };
            v.ref_time[leg] = now;
        }
        v.owed[leg] -= amount_in;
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
        Ok(())
    }

    /// Burn `amount` base units of SHARP and receive that share of the vault.
    ///
    /// Remaining accounts, three per leg in order: [component mint, caller's token
    /// account, vault token account], then the component token program(s).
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
        for extra in &rem[LEGS * 3..] {
            require!(
                ctx.accounts.vault.token_programs.contains(extra.key),
                VaultError::BadAccounts
            );
        }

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
            let held = {
                let data = vault_ai.try_borrow_data()?;
                TokenAccount::try_deserialize(&mut &data[..])?.amount
            };
            // Round down: the vault never pays out more than the share.
            let out = less_fee(share_floor(held, amount, supply)?, fee_bps);
            if out == 0 {
                continue;
            }
            token_interface::transfer_checked(
                CpiContext::new_with_signer(
                    v.token_programs[i],
                    TransferChecked {
                        from: vault_ai.clone(),
                        mint: mint_ai.clone(),
                        to: user_ai.clone(),
                        authority: ctx.accounts.vault.to_account_info(),
                    },
                    &[seeds],
                ),
                out,
                decimals,
            )?;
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

/// The reference rate after loosening for the time since it was last raised.
pub fn decayed_rate(reference: u128, since: i64, now: i64) -> u128 {
    let secs = now.saturating_sub(since).max(0) as u128;
    let full = BPS * 3600;
    let lost = (DECAY_BPS_PER_HOUR * secs).min(full);
    reference / full * (full - lost) + reference % full * (full - lost) / full
}

/// Lowest rate a crank may execute at, given the (already decayed) reference.
pub fn floor_of(reference: u128) -> u128 {
    reference / BPS * (BPS - TOLERANCE_BPS) + reference % BPS * (BPS - TOLERANCE_BPS) / BPS
}

fn share_floor(held: u64, amount: u64, supply: u64) -> Result<u64> {
    let p = (held as u128).checked_mul(amount as u128).ok_or(VaultError::Overflow)?;
    Ok((p / supply as u128) as u64)
}

/// `x` less the redeem haircut, rounded down.
fn less_fee(x: u64, fee_bps: u128) -> u64 {
    (x as u128 * (BPS - fee_bps) / BPS) as u64
}

/// Reads a vault token account and insists it is still the vault's alone.
fn checked_account(ai: &AccountInfo, program: &Pubkey, vault: &Pubkey, mint: &Pubkey) -> Result<u64> {
    require_keys_eq!(*ai.owner, *program, VaultError::VaultTampered);
    let data = ai.try_borrow_data()?;
    let t = TokenAccount::try_deserialize(&mut &data[..]).map_err(|_| error!(VaultError::VaultTampered))?;
    require!(
        t.owner == *vault
            && t.mint == *mint
            && Option::<Pubkey>::from(t.delegate).is_none()
            && Option::<Pubkey>::from(t.close_authority).is_none()
            && !t.is_frozen(),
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
    /// Reference rate per slot (token base units per lamport, times RATE_SCALE).
    pub ref_rate: [u128; SLOTS],
    /// When each reference rate was last raised (unix seconds).
    pub ref_time: [i64; SLOTS],
    /// Share of incoming SOL that buys and burns SHARP. Set once at initialize.
    pub burn_bps: u16,
    /// Total SHARP base units burned by the buy and burn.
    pub burned: u64,
    /// Haircut on redeem, left in the vault. Set once at initialize.
    pub redeem_fee_bps: u16,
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
    #[msg("leg must be 0 to 5")]
    BadLeg,
    #[msg("amount is below the smallest swap")]
    TooSmall,
    #[msg("amount is more than this leg is owed")]
    NotOwed,
    #[msg("swap program is not the whitelisted one")]
    BadSwapProgram,
    #[msg("the swap did not spend exactly the amount of wrapped SOL")]
    WrongSpend,
    #[msg("a vault account lost tokens or its owner, delegate, close authority or state changed")]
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
}
