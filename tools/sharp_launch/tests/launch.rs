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
const SUPPLY: u64 = 1_000_000_000 * 1_000_000;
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
    let rates = [1_000_000_000_000u128; 6];
    let ixs = init_ixs(&josh.pubkey(), &mint.pubkey(), &mints, &programs, rates, 2000, 150);
    assert!(tx_len(&svm, &ixs, &[&josh, &mint]) <= 1232, "init does not fit one transaction");
    send(&mut svm, &ixs, &[&josh, &mint]).expect("init");
    let vault = vault_pda(&mint.pubkey());
    let v = sharp_vault::Vault::try_deserialize(&mut &svm.get_account(&vault).unwrap().data[..]).unwrap();
    assert_eq!((v.burn_bps, v.redeem_fee_bps, v.mints), (2000, 150, mints));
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
    liquidity: u128,
    cost: u64,
}

/// Steps 1 and 4: token, then the pool seeded with the whole supply and 5 SOL at 1%.
fn launch_pool() -> Pool {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let nft = Keypair::new();
    let before = lamports(&svm, &josh.pubkey());
    let (ixs, liquidity) = pool_ixs(&josh.pubkey(), &mint.pubkey(), &nft.pubkey(), SUPPLY, 5 * SOL, 100);
    if let Err(e) = send(&mut svm, &ixs, &[&josh, &nft]) {
        panic!("pool: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    let cost = before - lamports(&svm, &josh.pubkey()) - 5 * SOL;
    Pool { svm, josh, mint, nft, liquidity, cost }
}

impl Pool {
    fn keys(&self) -> PoolKeys {
        pool_keys(&self.mint.pubkey(), &self.nft.pubkey())
    }
    fn position(&self) -> (u64, u128, u128, u128) {
        parse_position(&self.svm.get_account(&self.keys().position).unwrap().data).unwrap()
    }
    /// A stranger buys SHARP with `sol_in` lamports, then sells it all back.
    fn trade(&mut self, sol_in: u64) {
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
        let sell = swap_ix(&t.pubkey(), &sharp, &self.nft.pubkey(), false, got);
        if let Err(e) = send(&mut self.svm, &[sell], &[&t]) {
            panic!("sell: {:?}\n{:#?}", e.err, e.meta.logs);
        }
    }
    fn collect(&mut self) -> TxResult {
        let ixs = collect_ixs(&self.josh.pubkey(), &self.mint.pubkey(), &self.nft.pubkey());
        send(&mut self.svm, &ixs, &[&self.josh])
    }
}

#[test]
fn pool_is_created_and_seeded_with_everything() {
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
    let (_, unlocked, vested, locked) = p.position();
    assert_eq!((unlocked, vested, locked), (p.liquidity, 0, 0));
    // The position NFT sits in the launch wallet's name.
    let nft = p.svm.get_account(&k.nft_account).unwrap();
    assert_eq!(&nft.data[32..64], p.josh.pubkey().as_ref());
}

#[test]
fn fees_are_collected_in_sol_and_go_straight_to_the_vault() {
    let mut p = launch_pool();
    let vault = vault_pda(&p.mint.pubkey());
    p.trade(2 * SOL);
    let (fee_b, ..) = p.position();
    let _ = fee_b;
    let (josh_before, vault_before) = (lamports(&p.svm, &p.josh.pubkey()), lamports(&p.svm, &vault));
    let sharp_before = balance(&p.svm, &ata(&p.josh.pubkey(), &p.mint.pubkey(), &TOK));
    if let Err(e) = p.collect() {
        panic!("collect: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    let got = lamports(&p.svm, &vault) - vault_before;
    println!("fees to the vault from 2 SOL in and back out at 1%: {got} lamports");
    // Two trades of about 2 SOL at 1%, LP keeps 80%: about 0.032 SOL (plus the account rent).
    assert!(got > 30_000_000 && got < 40_000_000, "vault received {got}");
    // No fee is paid in SHARP, and the collector's own SOL only went down (fees, rent).
    assert_eq!(balance(&p.svm, &ata(&p.josh.pubkey(), &p.mint.pubkey(), &TOK)), sharp_before);
    assert!(lamports(&p.svm, &p.josh.pubkey()) < josh_before);
    assert!(p.svm.get_account(&ata(&p.josh.pubkey(), &WSOL, &TOK)).map(|a| a.lamports == 0).unwrap_or(true));
}

#[test]
fn only_the_position_holder_can_collect() {
    let mut p = launch_pool();
    p.trade(SOL);
    let thief = Keypair::new();
    p.svm.airdrop(&thief.pubkey(), SOL).unwrap();
    let mut ixs = collect_ixs(&p.josh.pubkey(), &p.mint.pubkey(), &p.nft.pubkey());
    // Same claim, but signed by someone else and paid to their accounts.
    let k = p.keys();
    let c = &mut ixs[2];
    c.accounts[3].pubkey = ata(&thief.pubkey(), &p.mint.pubkey(), &TOK);
    c.accounts[4].pubkey = ata(&thief.pubkey(), &WSOL, &TOK);
    c.accounts[10].pubkey = thief.pubkey();
    assert_eq!(c.accounts[9].pubkey, k.nft_account);
    let pre = vec![
        spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&thief.pubkey(), &thief.pubkey(), &WSOL, &TOK),
        spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&thief.pubkey(), &thief.pubkey(), &p.mint.pubkey(), &TOK),
        ixs[2].clone(),
    ];
    assert!(send(&mut p.svm, &pre, &[&thief]).is_err());
}

#[test]
fn locked_for_good_and_fees_still_collect() {
    let mut p = launch_pool();
    let vault = vault_pda(&p.mint.pubkey());
    let (_, unlocked, ..) = p.position();
    let lock = lock_ix(&p.josh.pubkey(), &p.mint.pubkey(), &p.nft.pubkey(), unlocked);
    if let Err(e) = send(&mut p.svm, &[lock], &[&p.josh]) {
        panic!("lock: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    let (_, unlocked, vested, locked) = p.position();
    assert_eq!((unlocked, vested, locked), (0, 0, p.liquidity));

    // remove_all_liquidity now has nothing it may take out.
    let k = p.keys();
    let j = p.josh.pubkey();
    let w = ata(&j, &WSOL, &TOK);
    let mut d = vec![10, 51, 61, 35, 112, 105, 24, 85];
    d.extend_from_slice(&[0u8; 16]);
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
            AccountMeta::new_readonly(k.nft_account, false),
            AccountMeta::new_readonly(j, true),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(TOK, false),
            AccountMeta::new_readonly(k.event_authority, false),
            AccountMeta::new_readonly(CP_AMM, false),
        ],
    );
    let mk = spl_associated_token_account_interface::instruction::create_associated_token_account_idempotent(&j, &j, &WSOL, &TOK);
    let (a_before, b_before) = (balance(&p.svm, &k.vault_a), balance(&p.svm, &k.vault_b));
    let _ = send(&mut p.svm, &[mk, remove], &[&p.josh]);
    assert_eq!((balance(&p.svm, &k.vault_a), balance(&p.svm, &k.vault_b)), (a_before, b_before), "locked liquidity left the pool");
    let close = spl_token_interface::instruction::close_account(&TOK, &w, &j, &j, &[]).unwrap();
    let _ = send(&mut p.svm, &[close], &[&p.josh]);

    p.trade(2 * SOL);
    let before = lamports(&p.svm, &vault);
    if let Err(e) = p.collect() {
        panic!("collect after lock: {:?}\n{:#?}", e.err, e.meta.logs);
    }
    assert!(lamports(&p.svm, &vault) - before > 30_000_000);
}

#[test]
fn crank_through_the_builder_with_a_lookup_table() {
    let (mut svm, josh) = base();
    let mint = launch_token(&mut svm, &josh);
    let sharp = mint.pubkey();
    let (mints, programs) = make_legs(&mut svm, &josh);
    let rate = sharp_vault::RATE_SCALE / 10;
    send(&mut svm, &init_ixs(&josh.pubkey(), &sharp, &mints, &programs, [rate; 6], 0, 150), &[&josh, &mint]).expect("init");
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
    let json = serde_json::json!({
        "swapInstruction": {
            "programId": mock_swap::id().to_string(),
            "accounts": accounts,
            "data": base64::engine::general_purpose::STANDARD.encode(mock_swap::instruction::Run { ops: vec![Op::Take(amount), Op::Give(out)] }.data()),
        },
        "addressLookupTableAddresses": [],
    });
    let (program, metas, data, tables) = parse_jupiter_swap(&json).unwrap();
    assert!(tables.is_empty());

    // The vault's own lookup table, made and frozen by the launch wallet.
    // The vault's own lookup table (made with the solana CLI at launch; written directly here).
    let addresses = vault_addresses(&sharp, &mints, &programs);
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
    svm.warp_to_slot(2_000);

    let cranker = Keypair::new();
    svm.airdrop(&cranker.pubkey(), SOL).unwrap();
    let ix = crank_ix(&cranker.pubkey(), &sharp, &mints, &programs, 0, amount, out, &program, &metas, data);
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
    assert_eq!(plan([5, 0, 0, 0, 0, 7], 2000, SOL + 12), [160_000_005, 160_000_000, 160_000_000, 160_000_000, 160_000_000, 200_000_007]);
}
