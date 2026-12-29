//! Test-only stand-in for a swap program (Jupiter in production). Never deployed.
//!
//! `run(ops)` walks `ops`; each op consumes accounts from the remaining accounts.
//! Accounts: authority (the caller's signer, here the vault PDA), pool PDA
//! (seeds ["pool"]), token program, then per op:
//!   Take / Give: [mint, from, to]   Approve: [account, delegate]
//!   SetOwner / SetClose: [account]  (new authority = pool PDA)
//!   MintTo: [mint, to]

use anchor_lang::prelude::*;
use anchor_spl::token_2022::spl_token_2022::instruction::AuthorityType;
use anchor_spl::token_interface::{
    self, Approve, Mint, MintTo, SetAuthority, TransferChecked,
};

declare_id!("7aHM3mDq3fjUdFxbc7vkYLUtMuhAxVTGs8bbUV64YV3W");

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub enum Op {
    /// Authority pays `amount` into the pool.
    Take(u64),
    /// Pool pays `amount` to the authority's account.
    Give(u64),
    /// Authority approves a delegate over its account.
    Approve(u64),
    /// Authority gives away ownership of its account.
    SetOwner,
    /// Authority sets a close authority on its account.
    SetClose,
    /// Authority mints (only works if it is the mint authority).
    MintTo(u64),
}

#[program]
pub mod mock_swap {
    use super::*;

    pub fn run<'info>(ctx: Context<'info, Run<'info>>, ops: Vec<Op>) -> Result<()> {
        let rem = ctx.remaining_accounts;
        let auth = ctx.accounts.authority.to_account_info();
        let pool = ctx.accounts.pool.to_account_info();
        let seeds: &[&[u8]] = &[b"pool", &[ctx.bumps.pool]];
        let mut k = 0usize;
        for op in ops {
            match op {
                Op::Take(amount) | Op::Give(amount) => {
                    let (mint, from, to) = (&rem[k], &rem[k + 1], &rem[k + 2]);
                    k += 3;
                    let decimals = {
                        let d = mint.try_borrow_data()?;
                        Mint::try_deserialize(&mut &d[..])?.decimals
                    };
                    let take = matches!(op, Op::Take(_));
                    let accounts = TransferChecked {
                        from: from.clone(),
                        mint: mint.clone(),
                        to: to.clone(),
                        authority: if take { auth.clone() } else { pool.clone() },
                    };
                    // Each transfer uses the token program that owns its mint, so one run
                    // can take wrapped SOL (legacy) and give a Token-2022 token.
                    let tp = *mint.owner;
                    if take {
                        token_interface::transfer_checked(CpiContext::new(tp, accounts), amount, decimals)?;
                    } else {
                        token_interface::transfer_checked(
                            CpiContext::new_with_signer(tp, accounts, &[seeds]),
                            amount,
                            decimals,
                        )?;
                    }
                }
                Op::Approve(amount) => {
                    let (acct, delegate) = (&rem[k], &rem[k + 1]);
                    k += 2;
                    token_interface::approve(
                        CpiContext::new(
                            *acct.owner,
                            Approve { to: acct.clone(), delegate: delegate.clone(), authority: auth.clone() },
                        ),
                        amount,
                    )?;
                }
                Op::SetOwner | Op::SetClose => {
                    let acct = &rem[k];
                    k += 1;
                    let kind = if matches!(op, Op::SetOwner) {
                        AuthorityType::AccountOwner
                    } else {
                        AuthorityType::CloseAccount
                    };
                    token_interface::set_authority(
                        CpiContext::new(
                            *acct.owner,
                            SetAuthority { current_authority: auth.clone(), account_or_mint: acct.clone() },
                        ),
                        kind,
                        Some(pool.key()),
                    )?;
                }
                Op::MintTo(amount) => {
                    let (mint, to) = (&rem[k], &rem[k + 1]);
                    k += 2;
                    token_interface::mint_to(
                        CpiContext::new(
                            *mint.owner,
                            MintTo { mint: mint.clone(), to: to.clone(), authority: auth.clone() },
                        ),
                        amount,
                    )?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Accounts)]
pub struct Run<'info> {
    pub authority: Signer<'info>,
    /// CHECK: the pool's signing PDA.
    #[account(seeds = [b"pool"], bump)]
    pub pool: UncheckedAccount<'info>,
    /// CHECK: token program used for the transfers.
    pub token_program: UncheckedAccount<'info>,
}
