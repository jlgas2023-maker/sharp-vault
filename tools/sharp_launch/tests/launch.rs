//! Local LiteSVM tests for the launch transactions. Nothing here touches a real cluster.
//! Metaplex and Meteora DAMM v2 are the real programs, dumped read-only from mainnet;
//! the vault is the test build that whitelists the mock swap program instead of Jupiter.

use {
    anchor_lang::{
        solana_program::{
            instruction::{AccountMeta, Instruction},
            pubkey::Pubkey,
        },
        AccountDeserialize, InstructionData,
    },
    litesvm::{
        types::{FailedTransactionMetadata, TransactionMetadata},
        LiteSVM,
    },
    mock_swap::Op,
    sharp_launch::*,
    solana_keypair::Keypair,
    solana_message::{v0, AddressLookupTableAccount, Message, VersionedMessage},
    solana_signer::Signer,
    solana_transaction::versioned::VersionedTransaction,
};

const VAULT_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/sharp_vault.so"));
const MOCK_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/mock_swap.so"));
const META_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/mpl_token_metadata.so"));
const AMM_SO: &[u8] = include_bytes!(concat!(env!("CARGO_TARGET_TMPDIR"), "/../test-deploy/cp_amm.so"));

const SOL: u64 = 1_000_000_000;
const DECIMALS: u8 = 6;
const SUPPLY: u64 = 100_000_000 * 1_000_000;
const NAME: &str = "SHARP";
const SYMBOL: &str = "SHARP";
const URI: &str = "https://investwithmeh.io/sharp-v2-token.json";

type TxResult = Result<TransactionMetadata, FailedTransactionMetadata>;

fn tx_len(svm: &LiteSVM, ixs: &[Instruction], signers: &[&Keypair]) -> usize {
    let msg = Message::new_with_blockhash(ixs, Some(&signers[0].pubkey()), &svm.latest_blockhash());
    bincode::serialize(&VersionedTransaction::try_new(VersionedMessage::Legacy(msg), signers).unwrap()).unwrap().len()
}
fn send(svm: &mut LiteSVM, ixs: &[Instruction], signers: &[&Keypair]) -> TxResult {
    svm.expire_blockhash();
    let mut all = vec![compute_limit(1_000_000)];
    all.extend_from_slice(ixs);
    let msg = Message::new_with_blockhash(&all, Some(&signers[0].pubkey()), &svm.latest_blockhash());
    let tx = VersionedTransaction::try_new(VersionedMessage::Legacy(msg), signers).unwrap();
    assert!(bincode::serialize(&tx).unwrap().len() <= 1232, "transaction too large");
    svm.send_transaction(tx)
}
/// Move past the pool-slot cooldown without moving the clock.
fn skip(svm: &mut LiteSVM) {
    let c = svm.get_sysvar::<solana_clock::Clock>();
    svm.warp_to_slot(c.slot + sharp_vault::POOL_COOLDOWN_SLOTS);
    let mut d = svm.get_sysvar::<solana_clock::Clock>();
    d.unix_timestamp = c.unix_timestamp;
    svm.set_sysvar(&d);
}
fn balance(svm: &LiteSVM, token_account: &Pubkey) -> u64 {
    svm.get_account(token_account).map(|a| u64::from_le_bytes(a.data[64..72].try_into().unwrap())).unwrap_or(0)
}
fn lamports(svm: &LiteSVM, key: &Pubkey) -> u64 {
    svm.get_account(key).map(|a| a.lamports).unwrap_or(0)
}

fn base() -> (LiteSVM, Keypair) {
    let mut svm = LiteSVM::new();
    svm.add_program(sharp_vault::id(), VAULT_SO).unwrap();
    svm.add_program(mock_swap::id(), MOCK_SO).unwrap();
    svm.add_program(METAPLEX, META_SO).unwrap();
    svm.add_program(CP_AMM, AMM_SO).unwrap();
    let mut data = vec![0u8; 82];
    data[44] = 9;
    data[45] = 1;
    svm.set_account(
        WSOL,
        solana_account::Account { lamports: svm.minimum_balance_for_rent_exemption(82), data, owner: TOK, executable: false, rent_epoch: 0 },
    )
    .unwrap();
    let josh = Keypair::new();
    svm.airdrop(&josh.pubkey(), 1_000 * SOL).unwrap();
    // A live cluster's slot and clock.
    svm.warp_to_slot(100_000);
    let mut c = svm.get_sysvar::<solana_clock::Clock>();
    c.unix_timestamp = 1_800_000_000;
    svm.set_sysvar(&c);
    (svm, josh)
}

/// Step 1 as the launch script runs it.
fn launch_token(svm: &mut LiteSVM, josh: &Keypair) -> Keypair {
    let mint = Keypair::new();
    let ixs = token_ixs(&josh.pubkey(), &mint.pubkey(), NAME, SYMBOL, URI, DECIMALS, SUPPLY, svm.minimum_balance_for_rent_exemption(MINT_LEN));
    send(svm, &ixs, &[josh, &mint]).expect("token transaction");
    mint
}

fn make_legs(svm: &mut LiteSVM, payer: &Keypair) -> ([Pubkey; 5], [Pubkey; 5]) {
    let mut mints = [Pubkey::default(); 5];
    let mut programs = [T22; 5];
    programs[3] = TOK;
    for i in 0..5 {
        let m = Keypair::new();
        let ixs = vec![
            solana_system_interface::instruction::create_account(&payer.pubkey(), &m.pubkey(), svm.minimum_balance_for_rent_exemption(82), 82, &programs[i]),
            if programs[i] == T22 {
                spl_token_2022_interface::instruction::initialize_mint2(&T22, &m.pubkey(), &payer.pubkey(), None, 8).unwrap()
            } else {
                spl_token_interface::instruction::initialize_mint2(&TOK, &m.pubkey(), &payer.pubkey(), None, 8).unwrap()
            },
        ];
        send(svm, &ixs, &[payer, &m]).expect("leg mint");
        mints[i] = m.pubkey();
    }
    (mints, programs)
}

#[test]
fn token_comes_out_final_in_one_transaction() {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let acc = svm.get_account(&mint.pubkey()).unwrap();
    assert_eq!(check_mint(&acc.owner, &acc.data, SUPPLY, DECIMALS), Vec::<String>::new());
    let md = svm.get_account(&metadata_pda(&mint.pubkey())).unwrap();
    assert_eq!(md.owner, METAPLEX);
    assert_eq!(check_metadata(&md.data, NAME, SYMBOL, URI), Vec::<String>::new());
    assert_eq!(parse_metadata(&md.data).unwrap().3, false);
    assert_eq!(md.data[323], 0, "is_mutable byte");
    assert_eq!(balance(&svm, &ata(&josh.pubkey(), &mint.pubkey(), &TOK)), SUPPLY);

    // Nobody can mint more, and Metaplex refuses any metadata update.
    let more = spl_token_interface::instruction::mint_to(&TOK, &mint.pubkey(), &ata(&josh.pubkey(), &mint.pubkey(), &TOK), &josh.pubkey(), &[], 1).unwrap();
    assert!(send(&mut svm, &[more], &[&josh]).is_err());
    // UpdateMetadataAccountV2 with new name / symbol / uri: refused, the data is immutable.
    let mut d = vec![15u8, 1];
    for s in ["OTHER", "OTHER", "https://example.com/other.json"] {
        d.extend_from_slice(&(s.len() as u32).to_le_bytes());
        d.extend_from_slice(s.as_bytes());
    }
    d.extend_from_slice(&[0, 0, 0, 0, 0]); // fee, no creators / collection / uses
    d.extend_from_slice(&[0, 0, 0]); // no authority change, no flags
    let upd = Instruction::new_with_bytes(METAPLEX, &d, vec![AccountMeta::new(metadata_pda(&mint.pubkey()), false), AccountMeta::new_readonly(josh.pubkey(), true)]);
    assert!(send(&mut svm, &[upd], &[&josh]).is_err());
    // Turning it mutable again is refused too.
    let upd = Instruction::new_with_bytes(METAPLEX, &[15u8, 0, 0, 0, 1, 1], vec![AccountMeta::new(metadata_pda(&mint.pubkey()), false), AccountMeta::new_readonly(josh.pubkey(), true)]);
    assert!(send(&mut svm, &[upd], &[&josh]).is_err());
    assert_eq!(check_metadata(&svm.get_account(&metadata_pda(&mint.pubkey())).unwrap().data, NAME, SYMBOL, URI), Vec::<String>::new());
}

#[test]
fn checks_catch_a_token_that_is_not_final() {
    let (mut svm, josh) = base();
    let mint = Keypair::new();
    let mut ixs = token_ixs(&josh.pubkey(), &mint.pubkey(), NAME, SYMBOL, URI, DECIMALS, SUPPLY, svm.minimum_balance_for_rent_exemption(MINT_LEN));
    ixs.pop(); // leave the mint authority in place
    send(&mut svm, &ixs, &[&josh, &mint]).unwrap();
    let acc = svm.get_account(&mint.pubkey()).unwrap();
    assert_eq!(check_mint(&acc.owner, &acc.data, SUPPLY, DECIMALS), vec!["mint authority is still set".to_string()]);
    assert_eq!(check_mint(&acc.owner, &acc.data, SUPPLY + 1, 9).len(), 3);
    assert_eq!(check_mint(&T22, &acc.data, SUPPLY, DECIMALS).len(), 2);
    let md = svm.get_account(&metadata_pda(&mint.pubkey())).unwrap();
    assert_eq!(check_metadata(&md.data, NAME, SYMBOL, "https://example.com/x.json").len(), 1);
}

#[test]
fn vault_opens_with_its_token_accounts() {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let (mints, programs) = make_legs(&mut svm, &josh);
    let rates = [1_000_000_000_000u128; 5];
    let ixs = init_ixs(&josh.pubkey(), &mint.pubkey(), &mints, &programs, rates, 3333, 3333, 150);
    assert!(tx_len(&svm, &ixs, &[&josh, &mint]) <= 1232, "init does not fit one transaction");
    send(&mut svm, &ixs, &[&josh, &mint]).expect("init");
    let vault = vault_pda(&mint.pubkey());
    let v = sharp_vault::Vault::try_deserialize(&mut &svm.get_account(&vault).unwrap().data[..]).unwrap();
    assert_eq!((v.burn_bps, v.lp_bps, v.redeem_fee_bps, v.mints), (3333, 3333, 150, mints));
    // The lp address and the pool are fixed by the program from the SHARP mint alone.
    let lp = lp_pda(&mint.pubkey());
    assert_eq!((v.lp, v.pool, v.lp_liquidity), (lp, pool_keys(&mint.pubkey(), &Pubkey::default()).pool, 0));
    let ixs = lp_account_ixs(&josh.pubkey(), &mint.pubkey());
    send(&mut svm, &ixs, &[&josh]).expect("lp accounts");
    assert!(svm.get_account(&ata(&lp, &mint.pubkey(), &TOK)).is_some());
    assert!(svm.get_account(&ata(&lp, &WSOL, &TOK)).is_some());
    for i in 0..5 {
        assert!(svm.get_account(&ata(&vault, &mints[i], &programs[i])).is_some());
    }
    assert!(svm.get_account(&ata(&vault, &WSOL, &TOK)).is_some());
    assert!(svm.get_account(&ata(&vault, &mint.pubkey(), &TOK)).is_some());
}

struct Pool {
    svm: LiteSVM,
    josh: Keypair,
    mint: Keypair,
    nft: Keypair,
    mints: [Pubkey; 5],
    programs: [Pubkey; 5],
    liquidity: u128,
    cost: u64,
    opened: i64,
}

/// The launch in script order: token, vault (thirds), lp accounts, then ONE transaction
/// that creates the pool with the whole supply and 5 SOL, locks the position for good
/// and hands its NFT to the vault's lp address.
fn launch_pool_with(open_fee_bps: u16, decay_secs: u64) -> Pool {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let sharp = mint.pubkey();
    let (mints, programs) = make_legs(&mut svm, &josh);
    let rates = [sharp_vault::RATE_SCALE / 10; 5];
    send(&mut svm, &init_ixs(&josh.pubkey(), &sharp, &mints, &programs, rates, 3333, 3333, 150), &[&josh, &mint]).expect("init");
    send(&mut svm, &lp_account_ixs(&josh.pubkey(), &sharp), &[&josh]).expect("lp accounts");
    let nft = Keypair::new();
    let before = lamports(&svm, &josh.pubkey());
    let (ixs, liquidity) = launch_pool_ixs(&josh.pubkey(), &sharp, &nft.pubkey(), SUPPLY, 5 * SOL, 100, open_fee_bps, decay_secs).unwrap();
    // As the launch tool sends it: with a compute limit and a priority fee.
    let mut full = vec![compute_limit(600_000), compute_price(50_000)];
    full.extend_from_slice(&ixs);
    let len = tx_len(&svm, &full, &[&josh, &nft]);
    assert!(len <= 1232, "pool + lock + hand-over is {len} bytes");
    let opened = svm.get_sysvar::<solana_clock::Clock>().unix_timestamp;
    match send(&mut svm, &ixs, &[&josh, &nft]) {
        Err(e) => panic!("pool: {:?}\n{:#?}", e.err, e.meta.logs),
        Ok(m) => println!("pool + lock + hand-over: {len} bytes, {} compute units", m.compute_units_consumed),
    }
    let cost = before - lamports(&svm, &josh.pubkey()) - 5 * SOL;
    Pool { svm, josh, mint, nft, mints, programs, liquidity, cost, opened }
}
fn launch_pool() -> Pool {
    launch_pool_with(100, 0)
}

impl Pool {
    fn keys(&self) -> PoolKeys {
        pool_keys(&self.mint.pubkey(), &self.nft.pubkey())
    }
    fn info(&self) -> PoolInfo {
        parse_pool(&self.svm.get_account(&self.keys().pool).unwrap().data).unwrap()
    }
    fn position(&self) -> (u64, u128, u128, u128) {
        parse_position(&self.svm.get_account(&self.keys().position).unwrap().data).unwrap()
    }
    /// A stranger buys SHARP with `sol_in` lamports. Returns the buyer and what they got.
    fn buy(&mut self, sol_in: u64) -> (Keypair, u64) {
        let t = Keypair::new();
        self.svm.airdrop(&t.pubkey(), sol_in + SOL).unwrap();
        let (sharp, w) = (self.mint.pubkey(), ata(&t.pubkey(), &WSOL, &TOK));
        let ixs = vec![
            spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&t.pubkey(), &t.pubkey(), &WSOL, &TOK),
            spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&t.pubkey(), &t.pubkey(), &sharp, &TOK),
            solana_system_interface::instruction::transfer(&t.pubkey(), &w, sol_in),
            spl_token_interface::instruction::sync_native(&TOK, &w).unwrap(),
            swap_ix(&t.pubkey(), &sharp, &self.nft.pubkey(), true, sol_in),
        ];
        if let Err(e) = send(&mut self.svm, &ixs, &[&t]) {
            panic!("buy: {:?}\n{:#?}", e.err, e.meta.logs);
        }
        let got = balance(&self.svm, &ata(&t.pubkey(), &sharp, &TOK));
        assert!(got > 0);
        (t, got)
    }
    /// A stranger buys SHARP with `sol_in` lamports, then sells it all back.
    fn trade(&mut self, sol_in: u64) {
        let (t, got) = self.buy(sol_in);
        let sell = swap_ix(&t.pubkey(), &self.mint.pubkey(), &self.nft.pubkey(), false, got);
        if let Err(e) = send(&mut self.svm, &[sell], &[&t]) {
            panic!("sell: {:?}\n{:#?}", e.err, e.meta.logs);
        }
    }
    /// Anyone collects the launch position's fees into the vault. Returns what the vault got.
    fn collect(&mut self) -> u64 {
        let vault = vault_pda(&self.mint.pubkey());
        let before = lamports(&self.svm, &vault);
        let caller = Keypair::new();
        self.svm.airdrop(&caller.pubkey(), SOL).unwrap();
        let ix = claim_launch_fees_ix(&caller.pubkey(), &self.mint.pubkey(), &self.nft.pubkey());
        if let Err(e) = send(&mut self.svm, &[ix], &[&caller]) {
            panic!("collect: {:?}\n{:#?}", e.err, e.meta.logs);
        }
        assert!(SOL - lamports(&self.svm, &caller.pubkey()) <= 10_000, "the caller pays the transaction fee only");
        lamports(&self.svm, &vault) - before
    }
}

#[test]
fn pool_is_created_seeded_locked_and_handed_over_in_one_transaction() {
    let p = launch_pool();
    let k = p.keys();
    println!("pool creation cost beyond the seed: {} lamports", p.cost);
    // Whole supply in the pool (rounding dust aside), nothing loose in the launch wallet.
    let in_pool = balance(&p.svm, &k.vault_a);
    let kept = balance(&p.svm, &ata(&p.josh.pubkey(), &p.mint.pubkey(), &TOK));
    assert_eq!(in_pool + kept, SUPPLY);
    assert!(kept <= SUPPLY / 1_000_000, "kept {kept}");
    let sol = balance(&p.svm, &k.vault_b);
    assert!(sol <= 5 * SOL && sol >= 5 * SOL - 5_000, "sol in pool {sol}");
    // The temporary wrapped SOL account is gone again.
    assert!(p.svm.get_account(&ata(&p.josh.pubkey(), &WSOL, &TOK)).map(|a| a.lamports == 0).unwrap_or(true));
    // All of the position is permanently locked.
    let (_, unlocked, vested, locked) = p.position();
    assert_eq!((unlocked, vested, locked), (0, 0, p.liquidity));
    // The position NFT sits in an account owned by the vault's lp address, not the launch wallet.
    let handed = p.svm.get_account(&handed_nft_account(&p.mint.pubkey(), &p.nft.pubkey())).unwrap();
    assert_eq!(&handed.data[32..64], lp_pda(&p.mint.pubkey()).as_ref());
    assert_eq!(u64::from_le_bytes(handed.data[64..72].try_into().unwrap()), 1);
    assert_eq!(balance(&p.svm, &k.nft_account), 0);

    // What the scripts read from the pool account matches the real program's layout.
    let i = p.info();
    let (sqrt_price, liquidity) = pool_math(SUPPLY, 5 * SOL);
    assert_eq!((i.liquidity, i.locked_liquidity, i.sqrt_price), (liquidity, liquidity, sqrt_price));
    assert_eq!(i.creator, p.josh.pubkey());
    assert_eq!((i.collect_fee_mode, i.activation_type, i.status, i.protocol_fee_percent), (1, 1, 0, 20));
    assert_eq!(i.activation_point as i64, p.opened);
    assert_eq!((i.cliff_fee_numerator, i.periods, i.final_fee_numerator()), (10_000_000, 0, 10_000_000));
    let depth = i.sol_depth() as u64;
    assert!(depth <= 5 * SOL && depth >= 5 * SOL - 5_000, "depth {depth}");
    assert_eq!(i.crank_cap(), depth / 400);
    let data = p.svm.get_account(&k.pool).unwrap().data;
    assert_eq!(&data[168..200], p.mint.pubkey().as_ref());
    assert_eq!(&data[200..232], WSOL.as_ref());
    assert_eq!(position_pool(&p.svm.get_account(&k.position).unwrap().data), Some(k.pool));
    assert_eq!(sharp_vault::Vault::try_deserialize(&mut &p.svm.get_account(&vault_pda(&p.mint.pubkey())).unwrap().data[..]).unwrap().pool, k.pool);
}

#[test]
fn fees_are_collected_in_sol_by_anyone_and_go_straight_to_the_vault() {
    let mut p = launch_pool();
    p.trade(2 * SOL);
    let sharp_before = balance(&p.svm, &ata(&lp_pda(&p.mint.pubkey()), &p.mint.pubkey(), &TOK));
    let got = p.collect();
    println!("fees to the vault from 2 SOL in and back out at 1%: {got} lamports");
    // Two trades of about 2 SOL at 1%, the position keeps 80%: about 0.032 SOL.
    assert!(got > 30_000_000 && got < 33_000_000, "vault received {got}");
    // No fee is paid in SHARP; the temporary account is closed; a second claim finds nothing.
    assert_eq!(balance(&p.svm, &ata(&lp_pda(&p.mint.pubkey()), &p.mint.pubkey(), &TOK)), sharp_before);
    assert!(p.svm.get_account(&fee_pda(&p.mint.pubkey())).map(|a| a.lamports == 0).unwrap_or(true));
    assert_eq!(p.collect(), 0);
}

#[test]
fn no_wallet_key_can_take_the_launch_fees_or_the_position() {
    let mut p = launch_pool();
    p.trade(SOL);
    let k = p.keys();
    let sharp = p.mint.pubkey();
    let handed = handed_nft_account(&sharp, &p.nft.pubkey());
    // The launch wallet no longer holds the NFT: its old claim path is dead.
    let ixs = collect_ixs(&p.josh.pubkey(), &sharp, &p.nft.pubkey());
    assert!(send(&mut p.svm, &ixs, &[&p.josh]).is_err());
    // Pointing the pool program's own claim at the handed account, signed by a wallet: refused.
    for who in [p.josh.insecure_clone(), Keypair::new()] {
        p.svm.airdrop(&who.pubkey(), SOL).unwrap();
        let mut ixs = collect_ixs(&who.pubkey(), &sharp, &p.nft.pubkey());
        let at = ixs.iter().position(|i| i.program_id == CP_AMM).unwrap();
        assert_eq!(ixs[at].accounts[9].pubkey, pool_keys(&sharp, &p.nft.pubkey()).nft_account);
        ixs[at].accounts[9].pubkey = handed;
        assert!(send(&mut p.svm, &ixs, &[&who]).is_err());
        // Nor can a wallet move the NFT back out.
        let back = spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&who.pubkey(), &who.pubkey(), &p.nft.pubkey(), &T22);
        let mut d = vec![12u8];
        d.extend_from_slice(&1u64.to_le_bytes());
        d.push(0);
        let mv = Instruction::new_with_bytes(
            T22,
            &d,
            vec![
                AccountMeta::new(handed, false),
                AccountMeta::new_readonly(p.nft.pubkey(), false),
                AccountMeta::new(ata(&who.pubkey(), &p.nft.pubkey(), &T22), false),
                AccountMeta::new_readonly(who.pubkey(), true),
            ],
        );
        assert!(send(&mut p.svm, &[back, mv], &[&who]).is_err());
    }
    assert_eq!(balance(&p.svm, &handed), 1);
    assert_eq!(k.pool, pool_keys(&sharp, &Pubkey::default()).pool);
    // The permissionless path still pays the vault in full.
    assert!(p.collect() > 15_000_000);
}

#[test]
fn locked_for_good_and_fees_still_collect() {
    let mut p = launch_pool();
    // remove_all_liquidity has nothing it may take out, whoever signs.
    let k = p.keys();
    let j = p.josh.pubkey();
    let w = ata(&j, &WSOL, &TOK);
    let mut d = vec![10, 51, 61, 35, 112, 105, 24, 85];
    d.extend_from_slice(&[0u8; 16]);
    for nft_account in [k.nft_account, handed_nft_account(&p.mint.pubkey(), &p.nft.pubkey())] {
        let remove = Instruction::new_with_bytes(
            CP_AMM,
            &d,
            vec![
                AccountMeta::new_readonly(CP_AMM_AUTHORITY, false),
                AccountMeta::new(k.pool, false),
                AccountMeta::new(k.position, false),
                AccountMeta::new(ata(&j, &p.mint.pubkey(), &TOK), false),
                AccountMeta::new(w, false),
                AccountMeta::new(k.vault_a, false),
                AccountMeta::new(k.vault_b, false),
                AccountMeta::new_readonly(p.mint.pubkey(), false),
                AccountMeta::new_readonly(WSOL, false),
                AccountMeta::new_readonly(nft_account, false),
                AccountMeta::new_readonly(j, true),
                AccountMeta::new_readonly(TOK, false),
                AccountMeta::new_readonly(TOK, false),
                AccountMeta::new_readonly(k.event_authority, false),
                AccountMeta::new_readonly(CP_AMM, false),
            ],
        );
        let mk = spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&j, &j, &WSOL, &TOK);
        let (a_before, b_before) = (balance(&p.svm, &k.vault_a), balance(&p.svm, &k.vault_b));
        assert!(send(&mut p.svm, &[mk, remove], &[&p.josh]).is_err());
        assert_eq!((balance(&p.svm, &k.vault_a), balance(&p.svm, &k.vault_b)), (a_before, b_before), "locked liquidity left the pool");
    }
    p.trade(2 * SOL);
    assert!(p.collect() > 30_000_000);
}

/// The opening fee: 5% at the start, stepping down to the 1% base over an hour, then
/// 1% for good. Measured on real trades against the real pool program. Of every fee,
/// 80% goes to the locked position (and from there to the vault), 20% to Meteora.
#[test]
fn opening_fee_starts_at_5_percent_and_settles_at_exactly_1_percent() {
    assert!(fee_schedule(100, 501, 3600).is_err(), "never above 5%");
    assert!(fee_schedule(100, 50, 3600).is_err());
    assert!(fee_schedule(100, 500, 100_000).is_err());
    assert!(fee_schedule(100, 500, 30).is_err());
    assert_eq!(fee_schedule(100, 500, 3600).unwrap(), (50_000_000, 400, 9, 100_000));
    assert_eq!(fee_schedule(100, 100, 3600).unwrap(), (10_000_000, 0, 0, 0));

    let mut p = launch_pool_with(500, 3600);
    let i = p.info();
    assert_eq!((i.cliff_fee_numerator, i.periods, i.period_secs, i.reduction), (50_000_000, 400, 9, 100_000));
    assert_eq!((i.final_fee_numerator(), i.protocol_fee_percent, i.activation_type, i.collect_fee_mode), (10_000_000, 20, 1, 1));
    assert_eq!(i.activation_point as i64, p.opened);
    let pool = p.keys().pool;
    let protocol_fee = |p: &Pool| u64::from_le_bytes(p.svm.get_account(&pool).unwrap().data[400..408].try_into().unwrap());
    for (secs, fee_bps) in [(0i64, 500u64), (900, 400), (1800, 300), (3599, 101), (3600, 100), (36_000, 100), (10 * 365 * 86_400, 100)] {
        let mut c = p.svm.get_sysvar::<solana_clock::Clock>();
        c.unix_timestamp = p.opened + secs;
        p.svm.set_sysvar(&c);
        assert_eq!(i.fee_numerator_at((p.opened + secs) as u64), fee_bps * 100_000);
        let before = protocol_fee(&p);
        p.buy(SOL);
        let to_meteora = protocol_fee(&p) - before;
        let to_vault = p.collect();
        println!("opening fee: +{secs}s a 1 SOL buy pays {} lamports: {to_vault} to the vault, {to_meteora} to Meteora", to_vault + to_meteora);
        let fee = SOL / 10_000 * fee_bps;
        assert!((to_vault + to_meteora).abs_diff(fee) <= 2, "fee {} at +{secs}s, expected {fee}", to_vault + to_meteora);
        assert!(to_meteora.abs_diff(fee / 5) <= 2 && to_vault.abs_diff(fee / 5 * 4) <= 2);
    }
    // The schedule in the pool account never changed.
    let j = p.info();
    assert_eq!((j.cliff_fee_numerator, j.periods, j.period_secs, j.reduction), (50_000_000, 400, 9, 100_000));
}

#[test]
fn crank_through_the_builder_with_a_lookup_table() {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let sharp = mint.pubkey();
    let (mints, programs) = make_legs(&mut svm, &josh);
    let rate = sharp_vault::RATE_SCALE / 10;
    send(&mut svm, &init_ixs(&josh.pubkey(), &sharp, &mints, &programs, [rate; 5], 0, 0, 150), &[&josh, &mint]).expect("init");
    let vault = vault_pda(&sharp);
    send(&mut svm, &[solana_system_interface::instruction::transfer(&josh.pubkey(), &vault, SOL)], &[&josh]).unwrap();

    // Mock pool with leg 0 inventory.
    let pool = Pubkey::find_program_address(&[b"pool"], &mock_swap::id()).0;
    let mk = |m: &Pubkey, p: &Pubkey| spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&josh.pubkey(), &pool, m, p);
    let fill = spl_token_2022_interface::instruction::mint_to(&T22, &mints[0], &ata(&pool, &mints[0], &T22), &josh.pubkey(), &[], u64::MAX / 4).unwrap();
    send(&mut svm, &[mk(&mints[0], &T22), mk(&WSOL, &TOK), fill], &[&josh]).unwrap();

    let amount = SOL / 5;
    let out = (amount as u128 * rate / sharp_vault::RATE_SCALE) as u64;
    // What Jupiter's swap-instructions response looks like, with the mock as the program.
    let cranker = Keypair::new();
    svm.airdrop(&cranker.pubkey(), SOL).unwrap();
    let stranger = Keypair::new().pubkey();
    let accounts: Vec<serde_json::Value> = [
        (vault, true, false),
        (pool, false, false),
        (TOK, false, false),
        (WSOL, false, false),
        (ata(&vault, &WSOL, &TOK), false, true),
        (ata(&pool, &WSOL, &TOK), false, true),
        (mints[0], false, false),
        (ata(&pool, &mints[0], &T22), false, true),
        (ata(&vault, &mints[0], &T22), false, true),
        (T22, false, false),
    ]
    .iter()
    .map(|(k, s, w)| serde_json::json!({"pubkey": k.to_string(), "isSigner": s, "isWritable": w}))
    .collect();
    use base64::Engine;
    let ata_program = spl_associated_token_account_interface::program::id().to_string();
    let setup = |owner: &Pubkey, mint: &Pubkey, program: &Pubkey, ix_program: &str| {
        let keys = [stranger, ata(owner, mint, program), *owner, *mint, SYSTEM, *program];
        let accts: Vec<serde_json::Value> = keys.iter().map(|k| serde_json::json!({"pubkey": k.to_string(), "isSigner": false, "isWritable": true})).collect();
        serde_json::json!({"programId": ix_program, "accounts": accts, "data": "AQ=="})
    };
    let json = serde_json::json!({
        "setupInstructions": [
            setup(&vault, &USDC, &TOK, &ata_program),              // kept: the vault's own account of an allowed mint
            setup(&stranger, &USDC, &TOK, &ata_program),           // someone else's account
            setup(&vault, &stranger, &TOK, &ata_program),          // a mint that is not on the list
            setup(&vault, &USDC, &stranger, &ata_program),         // not a token program
            setup(&vault, &USDC, &TOK, &SYSTEM.to_string()),       // not the token account program
        ],
        "swapInstruction": {
            "programId": mock_swap::id().to_string(),
            "accounts": accounts,
            "data": base64::engine::general_purpose::STANDARD.encode(mock_swap::instruction::Run { ops: vec![Op::Take(amount), Op::Give(out)] }.data()),
        },
        "addressLookupTableAddresses": [],
    });
    let (program, metas, data, tables) = parse_jupiter_swap(&json).unwrap();
    assert!(tables.is_empty());
    // Setup: the cranker pays rent only for the vault's own accounts of listed mints.
    let allowed = [WSOL, sharp, USDC, USDT, mints[0]];
    let pre = parse_jupiter_setup(&json, &cranker.pubkey(), &vault, &allowed);
    assert_eq!(pre.len(), 1);
    assert_eq!(pre[0].accounts[0].pubkey, cranker.pubkey());
    assert_eq!((pre[0].accounts[2].pubkey, pre[0].accounts[3].pubkey), (vault, USDC));

    // The builder refuses a swap that names another signer, or the cranker's wallet.
    let mut bad = metas.clone();
    bad.push(AccountMeta::new_readonly(stranger, true));
    assert!(crank_ix(&cranker.pubkey(), &sharp, &mints, &programs, 0, amount, out, &program, &bad, data.clone()).is_err());
    let mut bad = metas.clone();
    bad.push(AccountMeta::new(cranker.pubkey(), false));
    assert!(crank_ix(&cranker.pubkey(), &sharp, &mints, &programs, 0, amount, out, &program, &bad, data.clone()).is_err());

    // The vault's own lookup table (made with the solana CLI at launch; written directly here).
    let addresses = vault_addresses(&sharp, &mints, &programs);
    assert!(addresses.contains(&pool_keys(&sharp, &Pubkey::default()).pool));
    let table = Keypair::new().pubkey();
    let mut d = vec![0u8; 56];
    d[0] = 1;
    d[4..12].copy_from_slice(&u64::MAX.to_le_bytes());
    for a in &addresses {
        d.extend_from_slice(a.as_ref());
    }
    svm.set_account(table, solana_account::Account { lamports: SOL, data: d, owner: ALT_PROGRAM, executable: false, rent_epoch: 0 }).unwrap();
    let stored = parse_alt(&svm.get_account(&table).unwrap().data);
    assert_eq!(stored, addresses);
    skip(&mut svm);

    let ix = crank_ix(&cranker.pubkey(), &sharp, &mints, &programs, 0, amount, out, &program, &metas, data).unwrap();
    // Only the cranker signs the transaction; nothing in the swap carries a signer flag.
    assert_eq!(ix.accounts.iter().filter(|m| m.is_signer).map(|m| m.pubkey).collect::<Vec<_>>(), vec![cranker.pubkey()]);
    svm.expire_blockhash();
    let lookups = [AddressLookupTableAccount { key: table, addresses: stored }];
    let ixs = [compute_limit(600_000), ix];
    let legacy = bincode::serialize(&VersionedTransaction::try_new(VersionedMessage::Legacy(Message::new_with_blockhash(&ixs, Some(&cranker.pubkey()), &svm.latest_blockhash())), &[&cranker]).unwrap()).unwrap().len();
    let msg = v0::Message::try_compile(&cranker.pubkey(), &ixs, &lookups, svm.latest_blockhash()).unwrap();
    let tx = VersionedTransaction::try_new(VersionedMessage::V0(msg), &[&cranker]).unwrap();
    let with_table = bincode::serialize(&tx).unwrap().len();
    println!("crank transaction: {legacy} bytes plain, {with_table} bytes with the vault lookup table");
    assert!(with_table < legacy);
    if let Err(e) = svm.send_transaction(tx) {
        panic!("crank: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    assert_eq!(balance(&svm, &ata(&vault, &mints[0], &T22)), out);
    let v = sharp_vault::Vault::try_deserialize(&mut &svm.get_account(&vault).unwrap().data[..]).unwrap();
    assert_eq!(v.owed[0], 0);
    assert_eq!(v.owed[1], amount);
    // The script's floor sums match the program's.
    let now = svm.get_sysvar::<solana_clock::Clock>().unix_timestamp;
    assert_eq!(leg_floor(&v, 0, now), rate / 100 * 99);
    assert_eq!(min_out_at(rate, amount), out);
    assert_eq!(min_out_at(rate + 1, amount), out + 1);
}

#[test]
fn pool_math_matches_the_seed() {
    let (sqrt_price, l) = pool_math(SUPPLY, 5 * SOL);
    // price = lamports per SHARP base unit, as a Q64.64 square root
    let p = (sqrt_price as f64 / 2f64.powi(64)).powi(2);
    assert!((p / (5.0 * SOL as f64 / SUPPLY as f64) - 1.0).abs() < 1e-9);
    assert!(l > 0);
    assert_eq!(rate_from_quote(1_000_000_000, 250_000_000), sharp_vault::RATE_SCALE / 4);
    // 1 SOL fresh at 20% burn: 0.2 to the burn slot, 0.16 to each leg, on top of what is owed.
    assert_eq!(plan([5, 0, 0, 0, 0, 7, 0], 2000, 0, SOL + 12), [160_000_005, 160_000_000, 160_000_000, 160_000_000, 160_000_000, 200_000_007, 0]);
    // Thirds: 1 SOL fresh is 0.3333 burn, 0.3333 liquidity, 0.06668 to each stock.
    assert_eq!(plan([0; 7], 3333, 3333, SOL), [66_680_000, 66_680_000, 66_680_000, 66_680_000, 66_680_000, 333_300_000, 333_300_000]);
}

// ------------------------------------------------------------ liquidity slot
// Real Meteora DAMM v2 program; the swap leg uses the mock (test build of the vault).

const TOO_SMALL: u32 = 6006;
const BELOW_FLOOR: u32 = 6012;
const ZERO_AMOUNT: u32 = 6013;
const BAD_POSITION: u32 = 6018;
const TOO_BIG: u32 = 6020;
const TOO_SOON: u32 = 6021;

fn custom(res: &TxResult) -> Option<u32> {
    let s = format!("{:?}", res.as_ref().err()?.err);
    let at = s.find("Custom(")? + 7;
    s[at..].split(')').next()?.parse().ok()
}

struct Lp {
    p: Pool,
    lp_nft: Keypair,
    mock_pool: Pubkey,
    trader: Keypair,
}

/// The launch in script order (see `launch_pool_with`), then the lp address's own empty
/// position. Then a trader buys `pre_buy` lamports of SHARP; half of it stocks the mock
/// swap pool, half stays with the trader.
fn launch_lp(pre_buy: u64) -> Lp {
    let mut p = launch_pool();
    let sharp = p.mint.pubkey();
    // Anyone can make the lp address's position: a stranger pays, the lp address signs nothing.
    let (maker, lp_nft) = (Keypair::new(), Keypair::new());
    p.svm.airdrop(&maker.pubkey(), SOL).unwrap();
    let r = send(&mut p.svm, &[lp_position_ix(&maker.pubkey(), &sharp, &lp_nft.pubkey())], &[&maker, &lp_nft]);
    if let Err(e) = &r {
        panic!("lp position: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    println!("lp position: {} compute units, cost {} lamports", r.unwrap().compute_units_consumed, SOL - lamports(&p.svm, &maker.pubkey()));

    let trader = Keypair::new();
    p.svm.airdrop(&trader.pubkey(), pre_buy + 10 * SOL).unwrap();
    let t = trader.pubkey();
    let w = ata(&t, &WSOL, &TOK);
    let mock_pool = Pubkey::find_program_address(&[b"pool"], &mock_swap::id()).0;
    let mk = |o: &Pubkey, m: &Pubkey| spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&t, o, m, &TOK);
    let ixs = vec![
        mk(&t, &WSOL),
        mk(&t, &sharp),
        mk(&mock_pool, &sharp),
        mk(&mock_pool, &WSOL),
        solana_system_interface::instruction::transfer(&t, &w, pre_buy),
        spl_token_interface::instruction::sync_native(&TOK, &w).unwrap(),
        swap_ix(&t, &sharp, &p.nft.pubkey(), true, pre_buy),
    ];
    send(&mut p.svm, &ixs, &[&trader]).expect("pre-buy");
    let got = balance(&p.svm, &ata(&t, &sharp, &TOK));
    let give = spl_token_interface::instruction::transfer(&TOK, &ata(&t, &sharp, &TOK), &ata(&mock_pool, &sharp, &TOK), &t, &[], got / 2).unwrap();
    send(&mut p.svm, &[give], &[&trader]).expect("stock the mock pool");
    Lp { p, lp_nft, mock_pool, trader }
}

impl Lp {
    fn sharp(&self) -> Pubkey {
        self.p.mint.pubkey()
    }
    fn vault(&self) -> sharp_vault::Vault {
        sharp_vault::Vault::try_deserialize(&mut &self.p.svm.get_account(&vault_pda(&self.sharp())).unwrap().data[..]).unwrap()
    }
    fn deposit(&mut self, amount: u64) {
        let ix = solana_system_interface::instruction::transfer(&self.p.josh.pubkey(), &vault_pda(&self.sharp()), amount);
        send(&mut self.p.svm, &[ix], &[&self.p.josh]).unwrap();
    }
    fn sqrt_price(&self) -> u128 {
        parse_pool_sqrt_price(&self.p.svm.get_account(&self.p.keys().pool).unwrap().data).unwrap()
    }
    /// SHARP base units per lamport at the pool's price, times RATE_SCALE.
    fn pool_rate(&self) -> u128 {
        sharp_vault::pool_rate(self.sqrt_price()).unwrap()
    }
    fn out_at(&self, amount: u64, bps: u128) -> u64 {
        (amount as u128 * self.pool_rate() / sharp_vault::RATE_SCALE * bps / 10_000) as u64
    }
    fn lp_sharp(&self) -> Pubkey {
        ata(&lp_pda(&self.sharp()), &self.sharp(), &TOK)
    }
    fn lp_balances(&self) -> (u64, u64) {
        let lp = lp_pda(&self.sharp());
        (balance(&self.p.svm, &ata(&lp, &self.sharp(), &TOK)), balance(&self.p.svm, &ata(&lp, &WSOL, &TOK)))
    }
    fn lp_position(&self) -> (u64, u128, u128, u128) {
        parse_position(&self.p.svm.get_account(&pool_keys(&self.sharp(), &self.lp_nft.pubkey()).position).unwrap().data).unwrap()
    }
    /// Liquidity slot crank through the builder, right now: the mock delivers `out`
    /// SHARP to `to` for `amount` lamports.
    fn lp_crank_now(&mut self, amount: u64, out: u64, to: Pubkey) -> TxResult {
        let sharp = self.sharp();
        let vault = vault_pda(&sharp);
        let metas = vec![
            AccountMeta::new_readonly(vault, true),
            AccountMeta::new_readonly(self.mock_pool, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new(ata(&vault, &WSOL, &TOK), false),
            AccountMeta::new(ata(&self.mock_pool, &WSOL, &TOK), false),
            AccountMeta::new_readonly(sharp, false),
            AccountMeta::new(ata(&self.mock_pool, &sharp, &TOK), false),
            AccountMeta::new(to, false),
        ];
        let data = mock_swap::instruction::Run { ops: vec![Op::Take(amount), Op::Give(out)] }.data();
        let cranker = Keypair::new();
        self.p.svm.airdrop(&cranker.pubkey(), SOL).unwrap();
        let ix = crank_ix(&cranker.pubkey(), &sharp, &self.p.mints, &self.p.programs, 6, amount, out, &mock_swap::id(), &metas, data).unwrap();
        send(&mut self.p.svm, &[ix], &[&cranker])
    }
    /// After the cooldown, at 1% under the pool price (what a 1% pool fee does).
    fn lp_crank_to(&mut self, amount: u64, to: Pubkey) -> TxResult {
        skip(&mut self.p.svm);
        let out = self.out_at(amount, 9_900);
        self.lp_crank_now(amount, out, to)
    }
    fn lp_crank(&mut self, amount: u64) -> TxResult {
        let to = self.lp_sharp();
        self.lp_crank_to(amount, to)
    }
    /// Everything the lp accounts can pay for at the pool's price.
    fn full_liquidity(&self) -> u128 {
        let (a, b) = self.lp_balances();
        liquidity_for(self.sqrt_price(), a, b)
    }
    fn lp_add_now(&mut self, liquidity: u128) -> TxResult {
        let caller = Keypair::new();
        self.p.svm.airdrop(&caller.pubkey(), SOL).unwrap();
        let ix = lp_add_ix(&caller.pubkey(), &self.sharp(), &self.lp_nft.pubkey(), liquidity);
        let r = send(&mut self.p.svm, &[ix], &[&caller]);
        if r.is_ok() {
            assert!(SOL - lamports(&self.p.svm, &caller.pubkey()) <= 10_000, "the caller pays the transaction fee only");
        }
        r
    }
    fn lp_add(&mut self, liquidity: u128) -> TxResult {
        skip(&mut self.p.svm);
        self.lp_add_now(liquidity)
    }
    /// The trader's SOL, wrapped and plain.
    fn trader_sol(&self) -> u64 {
        let t = self.trader.pubkey();
        lamports(&self.p.svm, &t) + balance(&self.p.svm, &ata(&t, &WSOL, &TOK))
    }
    fn trader_sharp(&self) -> u64 {
        balance(&self.p.svm, &ata(&self.trader.pubkey(), &self.sharp(), &TOK))
    }
    fn pump(&mut self, sol_in: u64) {
        let t = self.trader.pubkey();
        let ixs = vec![
            solana_system_interface::instruction::transfer(&t, &ata(&t, &WSOL, &TOK), sol_in),
            spl_token_interface::instruction::sync_native(&TOK, &ata(&t, &WSOL, &TOK)).unwrap(),
            swap_ix(&t, &self.sharp(), &self.p.nft.pubkey(), true, sol_in),
        ];
        send(&mut self.p.svm, &ixs, &[&self.trader]).expect("buy");
    }
    fn dump(&mut self, sharp_in: u64) {
        let ix = swap_ix(&self.trader.pubkey(), &self.sharp(), &self.p.nft.pubkey(), false, sharp_in);
        send(&mut self.p.svm, &[ix], &[&self.trader]).expect("sell");
    }
}

#[test]
fn liquidity_slot_adds_to_the_real_pool_and_locks_every_add() {
    let mut l = launch_lp(SOL / 5);
    let k = l.p.keys();
    let lp = lp_pda(&l.sharp());
    // The lp address owns the position's NFT account; the position starts empty.
    let nft_acct = l.p.svm.get_account(&pool_keys(&l.sharp(), &l.lp_nft.pubkey()).nft_account).unwrap();
    assert_eq!(&nft_acct.data[32..64], lp.as_ref());
    assert_eq!(l.lp_position(), (0, 0, 0, 0));

    l.deposit(3 * SOL);
    let amount = SOL / 100;
    let r = l.lp_crank(amount);
    if let Err(e) = &r {
        panic!("lp crank: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    println!("lp crank (mock swap): {} compute units", r.unwrap().compute_units_consumed);
    let (a, b) = l.lp_balances();
    assert!(a > 0);
    assert_eq!(b, amount, "SOL paired at the price the swap paid");
    assert_eq!(l.vault().owed[6], 999_900_000 - 2 * amount);

    let (pa, pb) = (balance(&l.p.svm, &k.vault_a), balance(&l.p.svm, &k.vault_b));
    let l1 = l.full_liquidity();
    assert!(l1 > 0);
    // Griefing and mistakes first; none of them moves anything.
    assert_eq!(custom(&l.lp_add(0)), Some(ZERO_AMOUNT));
    assert!(l.lp_add(l1 * 2).is_err(), "more than the accounts hold is refused by the pool program");
    assert_eq!(l.lp_balances(), (a, b));

    let r = l.lp_add(l1);
    if let Err(e) = &r {
        panic!("lp_add: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    println!("lp_add: {} compute units", r.unwrap().compute_units_consumed);
    let (a2, b2) = l.lp_balances();
    let (da, db) = (balance(&l.p.svm, &k.vault_a) - pa, balance(&l.p.svm, &k.vault_b) - pb);
    assert_eq!((a - a2, b - b2), (da, db), "what left the lp accounts went into the pool");
    assert!(a2 <= a / 100_000, "SHARP left over: {a2} of {a}");
    assert!(b2 <= b / 40, "SOL left over: {b2} of {b}"); // the swap paid 1% over the pool price
    assert_eq!(l.lp_position(), (0, 0, 0, l1), "all of it permanently locked");
    assert_eq!(l.vault().lp_liquidity, l1);

    // A later add to the already locked position is locked too.
    l.lp_crank(amount).expect("second lp crank");
    let l2 = l.full_liquidity();
    l.lp_add(l2).expect("second lp_add");
    let (_, unlocked, vested, locked) = l.lp_position();
    assert_eq!((unlocked, vested, locked), (0, 0, l1 + l2));
    assert_eq!(l.vault().lp_liquidity, l1 + l2);

    // Nothing can be taken out of the locked position: remove_all_liquidity signed by
    // anyone but the lp address is refused, and the lp address signs no such call.
    let thief = Keypair::new();
    l.p.svm.airdrop(&thief.pubkey(), SOL).unwrap();
    let lk = pool_keys(&l.sharp(), &l.lp_nft.pubkey());
    let mut d = vec![10, 51, 61, 35, 112, 105, 24, 85];
    d.extend_from_slice(&[0u8; 16]);
    let remove = Instruction::new_with_bytes(
        CP_AMM,
        &d,
        vec![
            AccountMeta::new_readonly(CP_AMM_AUTHORITY, false),
            AccountMeta::new(lk.pool, false),
            AccountMeta::new(lk.position, false),
            AccountMeta::new(ata(&l.trader.pubkey(), &l.sharp(), &TOK), false),
            AccountMeta::new(ata(&l.trader.pubkey(), &WSOL, &TOK), false),
            AccountMeta::new(lk.vault_a, false),
            AccountMeta::new(lk.vault_b, false),
            AccountMeta::new_readonly(l.sharp(), false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new_readonly(lk.nft_account, false),
            AccountMeta::new_readonly(thief.pubkey(), true),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(lk.event_authority, false),
            AccountMeta::new_readonly(CP_AMM, false),
        ],
    );
    assert!(send(&mut l.p.svm, &[remove], &[&thief]).is_err());
    assert_eq!(l.lp_position().3, l1 + l2);
}

#[test]
fn lp_add_refuses_positions_that_are_not_the_lp_addresses_own_in_this_pool() {
    let mut l = launch_lp(SOL / 5);
    l.deposit(3 * SOL);
    l.lp_crank(SOL / 100).expect("lp crank");
    let liq = l.full_liquidity();
    let before = l.lp_balances();
    let sharp = l.sharp();
    let caller = Keypair::new();
    l.p.svm.airdrop(&caller.pubkey(), 10 * SOL).unwrap();
    skip(&mut l.p.svm);

    // 1. The launch position through the launch wallet's old (now empty) NFT account.
    let ix = lp_add_ix(&caller.pubkey(), &sharp, &l.p.nft.pubkey(), liq);
    assert!(send(&mut l.p.svm, &[ix], &[&caller]).is_err());
    // 2. A stranger's fresh position in the same pool.
    let own = Keypair::new();
    let mut mk = lp_position_ix(&caller.pubkey(), &sharp, &own.pubkey());
    mk.accounts[0].pubkey = caller.pubkey();
    send(&mut l.p.svm, &[mk], &[&caller, &own]).expect("stranger position");
    let ix = lp_add_ix(&caller.pubkey(), &sharp, &own.pubkey(), liq);
    assert!(send(&mut l.p.svm, &[ix], &[&caller]).is_err());
    // 3. A position the lp address does own, but in another pool.
    let other = launch_token(&mut l.p.svm, &l.p.josh);
    let (nft2, nft3) = (Keypair::new(), Keypair::new());
    let (ixs, _) = pool_ixs(&l.p.josh.pubkey(), &other.pubkey(), &nft2.pubkey(), SUPPLY, SOL, 100, 100, 0).unwrap();
    send(&mut l.p.svm, &ixs, &[&l.p.josh, &nft2]).expect("other pool");
    let mut mk = lp_position_ix(&caller.pubkey(), &other.pubkey(), &nft3.pubkey());
    mk.accounts[0].pubkey = lp_pda(&sharp);
    send(&mut l.p.svm, &[mk], &[&caller, &nft3]).expect("lp-owned position in the other pool");
    let ix = lp_add_ix(&caller.pubkey(), &sharp, &nft3.pubkey(), liq);
    assert_eq!(custom(&send(&mut l.p.svm, &[ix], &[&caller])), Some(BAD_POSITION));
    let claim = claim_lp_fees_ix(&caller.pubkey(), &sharp, &nft3.pubkey());
    assert_eq!(custom(&send(&mut l.p.svm, &[claim], &[&caller])), Some(BAD_POSITION));
    // ... and with the other pool's accounts swapped in as well: the pool address is fixed.
    let mut ix = lp_add_ix(&caller.pubkey(), &sharp, &nft3.pubkey(), liq);
    let k2 = pool_keys(&other.pubkey(), &nft3.pubkey());
    let k1 = pool_keys(&sharp, &nft3.pubkey());
    for m in ix.accounts.iter_mut() {
        if m.pubkey == k1.pool {
            m.pubkey = k2.pool;
        }
    }
    assert!(send(&mut l.p.svm, &[ix], &[&caller]).is_err());
    // 4. Token accounts that are not the lp address's.
    let mut ix = lp_add_ix(&caller.pubkey(), &sharp, &l.lp_nft.pubkey(), liq);
    let lp_sharp = ata(&lp_pda(&sharp), &sharp, &TOK);
    for m in ix.accounts.iter_mut() {
        if m.pubkey == lp_sharp {
            m.pubkey = ata(&vault_pda(&sharp), &sharp, &TOK);
        }
    }
    assert!(send(&mut l.p.svm, &[ix], &[&caller]).is_err());

    assert_eq!(l.lp_balances(), before);
    assert_eq!(l.lp_position(), (0, 0, 0, 0));
    l.lp_add(liq).expect("the real one still works");
}

/// Burn and liquidity slot cranks are priced off the real pool, capped at 0.25% of its
/// SOL and spaced 150 slots apart; `lp_add` is capped at 0.5% of its liquidity.
#[test]
fn pool_slot_cranks_are_priced_off_the_pool_capped_and_spaced() {
    let mut l = launch_lp(SOL / 5);
    l.deposit(3 * SOL);
    let to = l.lp_sharp();
    let info = l.p.info();
    let cap = info.crank_cap();
    let in_pool = balance(&l.p.svm, &l.p.keys().vault_b);
    assert!(info.sol_depth() as u64 <= in_pool && info.sol_depth() as u64 > in_pool / 1000 * 998, "depth {} vs {in_pool} in the pool", info.sol_depth());
    println!("pool holds {in_pool} lamports: largest crank {cap}, largest add {} of {} liquidity", info.lp_add_cap(), info.liquidity);
    let (rate, floor) = info.rate_and_floor().unwrap();
    assert_eq!(rate, l.pool_rate());
    skip(&mut l.p.svm);
    let out = l.out_at(cap + 1, 9_900);
    assert_eq!(custom(&l.lp_crank_now(cap + 1, out, to)), Some(TOO_BIG));
    // The floor the scripts compute is the program's: one unit under it is refused.
    let min = min_out_at(floor, cap);
    assert_eq!(custom(&l.lp_crank_now(cap, min - 1, to)), Some(BELOW_FLOOR));
    l.lp_crank_now(cap, min, to).expect("at the cap, at the floor");
    let out = l.out_at(cap / 2, 9_900);
    assert_eq!(custom(&l.lp_crank_now(cap / 2, out, to)), Some(TOO_SOON));

    let liq = l.full_liquidity();
    assert_eq!(custom(&l.lp_add_now(info.lp_add_cap() + 1)), Some(TOO_BIG));
    l.lp_add_now(liq * 3 / 4).expect("add");
    assert_eq!(custom(&l.lp_add_now(liq / 4)), Some(TOO_SOON));
    let rest = l.full_liquidity();
    l.lp_add(rest).expect("add after the cooldown");

    // The price moves up (someone buys): a crank at the new price goes through at once.
    l.pump(SOL / 2);
    let amount = SOL / 100;
    l.lp_crank(amount).expect("no stall after a rise");
    // The price moves down (they sell): the old price is refused at once, the new one passes.
    let stale = l.out_at(amount, 9_900);
    let held = l.trader_sharp();
    l.dump(held);
    skip(&mut l.p.svm);
    assert_eq!(custom(&l.lp_crank_now(amount, stale, to)), Some(BELOW_FLOOR));
    l.lp_crank(amount).expect("at the new price");
    // Waiting never loosens it.
    let mut c = l.p.svm.get_sysvar::<solana_clock::Clock>();
    c.unix_timestamp += 400 * 3600;
    l.p.svm.set_sysvar(&c);
    skip(&mut l.p.svm);
    assert_eq!(custom(&l.lp_crank_now(amount, stale, to)), Some(BELOW_FLOOR));
}

/// Pushing the pool price in the same transaction as a crank (a sandwich) costs the
/// pusher more in pool fees than the crank can lose, because the crank is capped at
/// 0.25% of the pool's SOL. Numbers from the real pool program at a 1% fee.
#[test]
fn pushing_the_pool_before_a_crank_costs_more_than_it_gains() {
    let mut l = launch_lp(SOL / 5);
    l.deposit(3 * SOL);
    let to = l.lp_sharp();
    skip(&mut l.p.svm);
    let fair = l.pool_rate();
    let (sol_before, sharp_before) = (l.trader_sol(), l.trader_sharp());
    // The pusher buys 0.5 SOL of SHARP (about a tenth of the pool): SHARP gets about 20% dearer.
    l.pump(SOL / 2);
    let pushed = l.pool_rate();
    // The vault's crank, as large as allowed, at the worst price the program accepts.
    let info = l.p.info();
    let amount = info.crank_cap();
    let min = min_out_at(info.rate_and_floor().unwrap().1, amount);
    l.lp_crank_now(amount, min, to).expect("crank at the pushed price");
    // The pusher sells back what they bought.
    let bought = l.trader_sharp() - sharp_before;
    l.dump(bought);
    let cost = sol_before - l.trader_sol();
    // What the vault missed against the price before the push, in lamports.
    let fair_out = amount as u128 * fair / sharp_vault::RATE_SCALE;
    let gain = ((fair_out - min as u128) * sharp_vault::RATE_SCALE / fair) as u64;
    println!(
        "sandwich: price pushed {} bps, crank {amount} lamports, the most it can lose {gain} lamports, the push cost {cost} lamports in pool fees ({}x)",
        (fair - pushed) * 10_000 / fair,
        cost / gain.max(1)
    );
    assert!(cost > 3 * gain, "push cost {cost}, crank loss {gain}");
    // And the next crank has to wait 150 slots.
    assert_eq!(custom(&l.lp_crank_now(amount / 2, l.out_at(amount / 2, 9_900), to)), Some(TOO_SOON));
}

#[test]
fn lp_position_fees_go_to_the_vault_and_the_caller_gets_the_rent_back() {
    let mut l = launch_lp(SOL);
    let sharp = l.sharp();
    let vault = vault_pda(&sharp);
    l.deposit(3 * SOL);
    for _ in 0..4 {
        l.lp_crank(SOL / 100).expect("lp crank");
        let liq = l.full_liquidity();
        l.lp_add(liq).expect("lp_add");
    }
    l.p.collect(); // the launch position's fees so far, so that only new fees count below
    l.p.trade(2 * SOL);
    let caller = Keypair::new();
    l.p.svm.airdrop(&caller.pubkey(), SOL).unwrap();
    let (vault_before, lp_before, owed_before) = (lamports(&l.p.svm, &vault), l.lp_balances(), l.vault().owed);
    let r = send(&mut l.p.svm, &[claim_lp_fees_ix(&caller.pubkey(), &sharp, &l.lp_nft.pubkey())], &[&caller]);
    if let Err(e) = &r {
        panic!("claim_lp_fees: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    println!("claim_lp_fees: {} compute units", r.unwrap().compute_units_consumed);
    let got = lamports(&l.p.svm, &vault) - vault_before;
    let share = l.lp_position().3 * 1_000_000 / l.p.info().liquidity;
    println!("lp position ({share} millionths of the pool) fees to the vault: {got} lamports");
    // Two 2 SOL trades at 1% with 80% to the positions, this one's share of it.
    let want = (32_000_000 * share / 1_000_000) as u64;
    assert!(got > want * 9 / 10 && got < want * 11 / 10, "vault received {got}, expected about {want}");
    assert!(SOL - lamports(&l.p.svm, &caller.pubkey()) <= 10_000, "caller paid the transaction fee only");
    assert!(l.p.svm.get_account(&fee_pda(&sharp)).map(|a| a.lamports == 0).unwrap_or(true), "temporary account closed");
    assert_eq!(l.lp_balances(), lp_before, "no fee is paid in SHARP and nothing else moved");
    assert_eq!(l.lp_position().0, 0);
    // The fees are plain vault SOL now: the next crank splits them by the same thirds.
    assert_eq!(l.vault().owed, owed_before);
    let spendable = lamports(&l.p.svm, &vault) - l.p.svm.minimum_balance_for_rent_exemption(l.p.svm.get_account(&vault).unwrap().data.len());
    let planned = plan(owed_before, 3333, 3333, spendable);
    assert!(planned[6] > owed_before[6]);
    // Claiming again with nothing new is harmless.
    let again = Keypair::new();
    l.p.svm.airdrop(&again.pubkey(), SOL).unwrap();
    send(&mut l.p.svm, &[claim_lp_fees_ix(&again.pubkey(), &sharp, &l.lp_nft.pubkey())], &[&again]).expect("empty claim");
    assert_eq!(lamports(&l.p.svm, &vault) - vault_before, got);
    // The launch position pays the vault through the same instruction: the rest of the fees.
    let rest = l.p.collect();
    assert!((got + rest) > 30_000_000 && (got + rest) < 33_000_000, "both positions together: {}", got + rest);
}

#[test]
fn redeem_pays_nothing_from_the_lp_address() {
    let mut l = launch_lp(SOL / 5);
    let sharp = l.sharp();
    l.deposit(3 * SOL);
    l.lp_crank(SOL / 100).expect("lp crank");
    let liq = l.full_liquidity();
    l.lp_add(liq * 3 / 4).expect("partial add");
    let (waiting, position) = (l.lp_balances(), l.lp_position());
    assert!(waiting.0 > 0 && waiting.1 > 0);
    // SHARP delivered to the vault's own account instead does not count for this slot.
    let wrong = ata(&vault_pda(&sharp), &sharp, &TOK);
    assert!(l.lp_crank_to(SOL / 100, wrong).is_err());

    let t = l.trader.pubkey();
    let held = balance(&l.p.svm, &ata(&t, &sharp, &TOK));
    let vault = vault_pda(&sharp);
    let rent = l.p.svm.minimum_balance_for_rent_exemption(l.p.svm.get_account(&vault).unwrap().data.len());
    let pending = lamports(&l.p.svm, &vault) - rent;
    let supply = u64::from_le_bytes(l.p.svm.get_account(&sharp).unwrap().data[36..44].try_into().unwrap());
    let ixs = redeem_ixs(&t, &sharp, &l.p.mints, &l.p.programs, held, 0);
    let trader = l.trader.insecure_clone();
    send(&mut l.p.svm, &ixs, &[&trader]).expect("redeem");
    // Paid: that share of the vault's own SOL, less the 1.5% haircut. Nothing else.
    let paid = pending - (lamports(&l.p.svm, &vault) - rent);
    let share = (pending as u128 * held as u128 / supply as u128) as u64;
    assert_eq!(paid, (share as u128 * 9_850 / 10_000) as u64);
    assert_eq!(l.lp_balances(), waiting);
    assert_eq!(l.lp_position(), position);
    assert_eq!(lamports(&l.p.svm, &lp_pda(&sharp)), 0);
}

/// Review 2, finding 3, the other way round: an `lp_add` of one unit (or of anything
/// under half of what the accounts can pay for) is refused, moves nothing and does not
/// start the 150-slot wait, so the real add goes through straight after it.
#[test]
fn r2_3_a_dust_lp_add_is_refused_and_cannot_block_the_real_add() {
    let mut l = launch_lp(SOL / 5);
    l.deposit(3 * SOL);
    l.lp_crank(SOL / 100).expect("lp crank");
    let want = l.full_liquidity();
    let before = (l.lp_balances(), l.vault().lp_add_slot);
    for dust in [1, want / 1_000, want / 2 - want / 1_000] {
        assert_eq!(custom(&l.lp_add(dust)), Some(TOO_SMALL), "an add of {dust} of {want}");
        assert_eq!((l.lp_balances(), l.vault().lp_add_slot), before, "a refused add changes nothing");
        assert_eq!(l.lp_position(), (0, 0, 0, 0));
    }
    l.lp_add_now(want).expect("the real add, in the same slot as the last refused one");
    assert_eq!(l.vault().lp_liquidity, want);
    assert_eq!(l.lp_position(), (0, 0, 0, want));
}

/// The smallest add the program takes, at its edges. Just over half of what the lp
/// accounts can pay for passes; the rest passes after the wait (the largest add there
/// is always passes, so the rule can always be met). With more waiting than one add may
/// carry, half the cap is the line. What a dust-only account allows is measured last.
#[test]
fn the_lp_add_minimum_can_always_be_met() {
    let mut l = launch_lp(SOL / 5);
    l.deposit(3 * SOL);
    l.lp_crank(SOL / 100).expect("lp crank");
    let full = l.full_liquidity();
    assert!(full < l.p.info().lp_add_cap() / 2, "this case is about the accounts, not the cap");
    l.lp_add(full / 2 + full / 1_000).expect("just over half");
    let rest = l.full_liquidity();
    assert_eq!(custom(&l.lp_add(rest / 2 - rest / 1_000)), Some(TOO_SMALL));
    l.lp_add(rest).expect("all that is left");

    // Three cranks at the cap put more at the lp address than one add may carry.
    for _ in 0..3 {
        let cap = l.p.info().crank_cap();
        l.lp_crank(cap).expect("crank at the cap");
    }
    let (full, cap) = (l.full_liquidity(), l.p.info().lp_add_cap());
    assert!(full > cap, "{full} waiting, one add carries {cap}");
    assert_eq!(custom(&l.lp_add(full)), Some(TOO_BIG));
    let half = cap - cap / 2;
    assert_eq!(custom(&l.lp_add(half - 1)), Some(TOO_SMALL));
    let slot = l.vault().lp_add_slot;
    l.lp_add(half).expect("half the cap");
    assert!(l.vault().lp_add_slot > slot);
    let cap = l.p.info().lp_add_cap();
    l.lp_add(cap.min(l.full_liquidity())).expect("at the cap");
    let rest = l.full_liquidity();
    l.lp_add(rest.min(l.p.info().lp_add_cap())).expect("the rest");

    // What is left now is rounding dust in one account. An add of that dust is the
    // largest add there is, so it passes and starts one wait: about a minute, and
    // each one uses up at least half of the dust, so it cannot be repeated for long.
    let (a, b) = l.lp_balances();
    let mut dust_adds = 0;
    loop {
        let d = l.full_liquidity();
        if d == 0 || l.lp_add(d).is_err() {
            break;
        }
        dust_adds += 1;
        assert!(dust_adds < 40, "dust adds do not end");
    }
    println!("left at the lp address after the adds: {a} SHARP units, {b} lamports; dust adds that passed after that: {dust_adds}");
    // The next real crank and add are not held up for longer than the one wait.
    l.lp_crank(SOL / 100).expect("crank after the dust");
    let real = l.full_liquidity();
    l.lp_add(real).expect("the real add after the dust adds");
}

/// collect_fees.sh sends the fee claim and the cranks as ONE transaction. This builds
/// it the way the tool does (compute budget, both claims, then cranks, with the vault's
/// lookup table), measures how many mock-swap cranks fit, sends the largest that does,
/// and shows that a failing crank takes the claim down with it.
/// R3-1: a lamport sent to the vault's wrapped SOL account with a plain transfer (no
/// SyncNative) fails a bare crank with WrongSpend. The builder's crank transactions
/// carry a SyncNative on that account in front of the crank, so they go through.
#[test]
fn a_stray_lamport_in_the_vaults_wrapped_sol_account_does_not_stop_a_built_crank() {
    const WRONG_SPEND: u32 = 6009;
    let mut l = launch_lp(SOL / 5);
    let sharp = l.sharp();
    let vault = vault_pda(&sharp);
    let wsol_vault = ata(&vault, &WSOL, &TOK);
    let (mints, programs) = (l.p.mints, l.p.programs);
    l.deposit(30 * SOL);
    let josh = l.p.josh.insecure_clone();
    let mk = spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&josh.pubkey(), &l.mock_pool, &mints[0], &programs[0]);
    let to = ata(&l.mock_pool, &mints[0], &programs[0]);
    let fill = if programs[0] == T22 {
        spl_token_2022_interface::instruction::mint_to(&T22, &mints[0], &to, &josh.pubkey(), &[], u64::MAX / 4).unwrap()
    } else {
        spl_token_interface::instruction::mint_to(&TOK, &mints[0], &to, &josh.pubkey(), &[], u64::MAX / 4).unwrap()
    };
    send(&mut l.p.svm, &[mk, fill], &[&josh]).expect("mock inventory");

    let cranker = Keypair::new();
    l.p.svm.airdrop(&cranker.pubkey(), SOL).unwrap();
    let amount = SOL / 5;
    let rate = sharp_vault::RATE_SCALE / 10;
    let out = (amount as u128 * rate / sharp_vault::RATE_SCALE) as u64;
    let mock_pool = l.mock_pool;
    let crank = || -> Instruction {
        let metas = vec![
            AccountMeta::new_readonly(vault, true),
            AccountMeta::new_readonly(mock_pool, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new(wsol_vault, false),
            AccountMeta::new(ata(&mock_pool, &WSOL, &TOK), false),
            AccountMeta::new_readonly(mints[0], false),
            AccountMeta::new(to, false),
            AccountMeta::new(ata(&vault, &mints[0], &programs[0]), false),
            AccountMeta::new_readonly(programs[0], false),
        ];
        let data = mock_swap::instruction::Run { ops: vec![Op::Take(amount), Op::Give(out)] }.data();
        crank_ix(&cranker.pubkey(), &sharp, &mints, &programs, 0, amount, out, &mock_swap::id(), &metas, data).unwrap()
    };
    // What the `crank` command sends after the compute budget: SyncNative, then the crank.
    let built = || vec![sync_vault_wsol_ix(&sharp), crank()];
    let sync = sync_vault_wsol_ix(&sharp);
    assert_eq!((sync.program_id, sync.accounts.len(), sync.accounts[0].pubkey), (TOK, 1, wsol_vault));
    assert!(sync.accounts.iter().all(|m| !m.is_signer), "anyone can send it");

    send(&mut l.p.svm, &built(), &[&cranker]).expect("a built crank with nothing stray");
    let had = balance(&l.p.svm, &ata(&vault, &mints[0], &programs[0]));
    assert_eq!(had, out);

    // The grief: one lamport, no sync.
    let stray = |l: &mut Lp| {
        let ix = solana_system_interface::instruction::transfer(&josh.pubkey(), &wsol_vault, 1);
        send(&mut l.p.svm, &[ix], &[&josh]).expect("stray lamport");
    };
    stray(&mut l);
    l.p.svm.expire_blockhash();
    // Without the sync the crank is refused...
    let bare = send(&mut l.p.svm, &[crank()], &[&cranker]);
    assert_eq!(custom(&bare), Some(WRONG_SPEND), "a bare crank fails on the stray lamport");
    assert_eq!(balance(&l.p.svm, &ata(&vault, &mints[0], &programs[0])), had);
    // ...and the transaction the builder makes goes through.
    let r = send(&mut l.p.svm, &built(), &[&cranker]);
    if let Err(e) = &r {
        panic!("built crank with a stray lamport: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    assert_eq!(balance(&l.p.svm, &ata(&vault, &mints[0], &programs[0])), 2 * out);
    // The stray lamport is now one wrapped lamport in the vault's account; it stays there.
    assert_eq!(balance(&l.p.svm, &wsol_vault), 1);
    // Again, on top of the leftover, and as a v0 transaction like the tool sends.
    stray(&mut l);
    l.p.svm.expire_blockhash();
    let mut ixs = vec![compute_limit(1_400_000), compute_price(50_000)];
    ixs.extend(built());
    let (msg, bytes, locks) = compile_v0(&cranker.pubkey(), &ixs, &[], l.p.svm.latest_blockhash(), 1).unwrap();
    println!("sync + one mock crank, no lookup table: {bytes} bytes, {locks} accounts");
    let tx = VersionedTransaction::try_new(VersionedMessage::V0(msg), &[&cranker]).unwrap();
    if let Err(e) = l.p.svm.send_transaction(tx) {
        panic!("built crank, second stray lamport: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    assert_eq!(balance(&l.p.svm, &ata(&vault, &mints[0], &programs[0])), 3 * out);
    assert_eq!(balance(&l.p.svm, &wsol_vault), 2);
}

#[test]
fn claim_and_cranks_go_in_one_transaction() {
    let mut l = launch_lp(SOL / 5);
    let sharp = l.sharp();
    let vault = vault_pda(&sharp);
    let (mints, programs) = (l.p.mints, l.p.programs);
    // Fees to claim: enough that every stock leg is owed 0.2 SOL or more.
    l.p.trade(250 * SOL);
    let josh = l.p.josh.insecure_clone();
    for i in 0..5 {
        let mk = spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&josh.pubkey(), &l.mock_pool, &mints[i], &programs[i]);
        let to = ata(&l.mock_pool, &mints[i], &programs[i]);
        let fill = if programs[i] == T22 {
            spl_token_2022_interface::instruction::mint_to(&T22, &mints[i], &to, &josh.pubkey(), &[], u64::MAX / 4).unwrap()
        } else {
            spl_token_interface::instruction::mint_to(&TOK, &mints[i], &to, &josh.pubkey(), &[], u64::MAX / 4).unwrap()
        };
        send(&mut l.p.svm, &[mk, fill], &[&josh]).expect("mock inventory");
    }
    let table = Keypair::new().pubkey();
    let addresses = vault_addresses(&sharp, &mints, &programs);
    let mut d = vec![0u8; 56];
    d[0] = 1;
    d[4..12].copy_from_slice(&u64::MAX.to_le_bytes());
    for a in &addresses {
        d.extend_from_slice(a.as_ref());
    }
    l.p.svm.set_account(table, solana_account::Account { lamports: SOL, data: d, owner: ALT_PROGRAM, executable: false, rent_epoch: 0 }).unwrap();
    skip(&mut l.p.svm);
    let lookups = [AddressLookupTableAccount { key: table, addresses }];

    // What the vault will be owed once the claim has landed: the script learns the
    // claim's size from a simulation; here it is read from a throwaway copy of the claim.
    let cranker = Keypair::new();
    l.p.svm.airdrop(&cranker.pubkey(), SOL).unwrap();
    let claims = vec![claim_launch_fees_ix(&cranker.pubkey(), &sharp, &l.p.nft.pubkey()), claim_lp_fees_ix(&cranker.pubkey(), &sharp, &l.lp_nft.pubkey())];
    let rent = l.p.svm.minimum_balance_for_rent_exemption(l.p.svm.get_account(&vault).unwrap().data.len());
    let before = lamports(&l.p.svm, &vault);
    let msg = Message::new_with_blockhash(&claims, Some(&cranker.pubkey()), &l.p.svm.latest_blockhash());
    let sim = l.p.svm.simulate_transaction(VersionedTransaction::try_new(VersionedMessage::Legacy(msg), &[&cranker]).unwrap()).expect("simulated claim");
    let after = sim.post_accounts.iter().find(|(k, _)| *k == vault).map(|(_, a)| solana_account::ReadableAccount::lamports(a)).unwrap();
    assert_eq!(lamports(&l.p.svm, &vault), before, "a simulation moves nothing");
    let v = l.vault();
    let owed = plan(v.owed, v.burn_bps, v.lp_bps, after - rent);
    println!("the claim will bring {} lamports; owed after it: {owed:?}", after - before);
    assert!(owed[..5].iter().all(|o| *o >= sharp_vault::MIN_LEG_LAMPORTS));

    let rate = sharp_vault::RATE_SCALE / 10;
    let crank = |slot: u8, amount: u64, delivers: bool, l: &Lp| -> Instruction {
        let (mint, program, to, out) = if slot == 6 {
            (sharp, TOK, l.lp_sharp(), l.out_at(amount, 9_900))
        } else {
            let i = slot as usize;
            (mints[i], programs[i], ata(&vault, &mints[i], &programs[i]), (amount as u128 * rate / sharp_vault::RATE_SCALE) as u64)
        };
        let metas = vec![
            AccountMeta::new_readonly(vault, true),
            AccountMeta::new_readonly(l.mock_pool, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(WSOL, false),
            AccountMeta::new(ata(&vault, &WSOL, &TOK), false),
            AccountMeta::new(ata(&l.mock_pool, &WSOL, &TOK), false),
            AccountMeta::new_readonly(mint, false),
            AccountMeta::new(ata(&l.mock_pool, &mint, &program), false),
            AccountMeta::new(to, false),
            AccountMeta::new_readonly(program, false),
        ];
        let data = mock_swap::instruction::Run { ops: vec![Op::Take(amount), Op::Give(if delivers { out } else { out / 2 })] }.data();
        crank_ix(&cranker.pubkey(), &sharp, &mints, &programs, slot, amount, out, &mock_swap::id(), &metas, data).unwrap()
    };
    // Stock legs first, then one of the two pool slots (they share a wait).
    let lp_amount = (owed[6] / 2).min(l.p.info().crank_cap());
    let mut cranks: Vec<Instruction> = (0..5u8).map(|i| crank(i, owed[i as usize], true, &l)).collect();
    cranks.push(crank(6, lp_amount, true, &l));
    let build = |n: usize, cranks: &[Instruction], svm: &LiteSVM| {
        let mut ixs = vec![compute_limit(1_400_000), compute_price(50_000)];
        ixs.extend_from_slice(&claims);
        if n > 0 {
            ixs.push(sync_vault_wsol_ix(&sharp));
        }
        ixs.extend_from_slice(&cranks[..n]);
        compile_v0(&cranker.pubkey(), &ixs, &lookups, svm.latest_blockhash(), 1)
    };
    l.p.svm.expire_blockhash();
    let mut fits = 0;
    for n in 0..=cranks.len() {
        match build(n, &cranks, &l.p.svm) {
            Ok((_, bytes, locks)) => {
                println!("claim (both positions) + {n} mock cranks: {bytes} bytes of 1232, {locks} accounts of 64");
                fits = n;
            }
            Err(e) => println!("claim (both positions) + {n} mock cranks: does not fit ({e})"),
        }
    }
    assert!(fits >= 1, "the claim and at least one crank must fit");

    // A crank that fails takes the claim with it: nothing lands.
    let mut bad = cranks.clone();
    bad[fits - 1] = if fits == 6 { crank(6, lp_amount, false, &l) } else { crank((fits - 1) as u8, owed[fits - 1], false, &l) };
    let (msg, _, _) = build(fits, &bad, &l.p.svm).unwrap();
    let r = l.p.svm.send_transaction(VersionedTransaction::try_new(VersionedMessage::V0(msg), &[&cranker]).unwrap());
    assert!(r.is_err(), "a crank that delivers half fails the whole transaction");
    assert_eq!(lamports(&l.p.svm, &vault), before, "and the claim did not land either");

    l.p.svm.expire_blockhash();
    let (msg, bytes, locks) = build(fits, &cranks, &l.p.svm).unwrap();
    let tx = VersionedTransaction::try_new(VersionedMessage::V0(msg), &[&cranker]).unwrap();
    assert_eq!(bincode::serialize(&tx).unwrap().len(), bytes, "the size the builder reports is the size on the wire");
    match l.p.svm.send_transaction(tx) {
        Err(e) => panic!("claim + cranks: {:?}\n{:#?}", e.err, e.meta.logs),
        Ok(m) => println!("sent claim + {fits} cranks: {bytes} bytes, {locks} accounts, {} compute units", m.compute_units_consumed),
    }
    let v = l.vault();
    for i in 0..fits.min(5) {
        assert_eq!(v.owed[i], 0, "leg {i} was swapped in the claim's own transaction");
        assert_eq!(balance(&l.p.svm, &ata(&vault, &mints[i], &programs[i])), (owed[i] as u128 * rate / sharp_vault::RATE_SCALE) as u64);
    }
    if fits == 6 {
        assert_eq!(v.owed[6], owed[6] - 2 * lp_amount);
    }
    assert_eq!(v.owed[5], owed[5]);
}
