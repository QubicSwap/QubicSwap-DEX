use super::*;
impl Wallet {
    fn unlock_saved_wallet(&self, wallet_id: &str, password: &str) -> Result<Unlocked, String> {
        self.saved_wallet_file(wallet_id)?.unlock(password)
    }
    fn connect_for_test(&mut self, wallet_id: &str, password: &str) -> Result<(), String> {
        self.signed_out()?;
        let authenticated = self.begin_wallet_unlock(wallet_id)?.unlock(password)?;
        self.finish_wallet_unlock(wallet_id, authenticated, true, None)
    }
    fn save_other_profile(&mut self, name: &str, unlocked: Unlocked, current_password: &str) {
        let active = self.profile_id.clone().unwrap();
        self.disconnect();
        self.add_wallet(name.into(), unlocked).unwrap();
        self.disconnect();
        self.connect_for_test(&active, current_password).unwrap();
    }
    fn profile_management_hash(&self, wallet_id: &str, password: &str) -> String {
        self.begin_profile_management(wallet_id)
            .unwrap()
            .unlock(password)
            .unwrap()
            .into_hash()
    }
}
use std::fs;
#[test]
fn privileged_commands_reject_the_exchange_and_unknown_windows() {
    assert!(authorized("wallet", &["wallet"]).is_ok());
    for label in ["main", "wallet-copy", "external", ""] {
        assert!(authorized(label, &["wallet"]).is_err());
    }
    assert!(authorized("main", &["main"]).is_ok());
    assert!(authorized("wallet", &["main"]).is_err());
}

fn pending_review(wallet: &mut Wallet, request_id: &str) {
    let source = wallet
        .data
        .as_ref()
        .unwrap()
        .active_identity
        .clone()
        .unwrap();
    let mut bytes = vec![0; 80];
    bytes[..32].copy_from_slice(&keys::decode_identity(&source).unwrap());
    bytes[64] = 1;
    bytes[72..76].copy_from_slice(&100u32.to_le_bytes());
    let summary = transaction::decode(&bytes, request_id.into()).unwrap();
    let (response, _) = oneshot::channel();
    wallet.pending = Some(Pending {
        bytes,
        summary,
        escrow: None,
        tick_offset: None,
        active: wallet.active_selection(),
        phase: PendingPhase::Review,
        response,
        _prompt_authority: watch::channel(()).0,
    });
}

#[test]
fn revocation_closes_only_the_cancelled_requests_prompt_authority() {
    let mut wallet = local_wallet();
    pending_draft(&mut wallet, "cancelled");
    let (sender, previous) = watch::channel(());
    wallet.pending.as_mut().unwrap()._prompt_authority = sender;
    assert!(previous.has_changed().is_ok());
    wallet.reject();
    pending_draft(&mut wallet, "retry");
    let current = wallet
        .pending
        .as_ref()
        .unwrap()
        ._prompt_authority
        .subscribe();
    assert!(previous.has_changed().is_err());
    assert!(current.has_changed().is_ok());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn native_decisions_cannot_survive_cancellation_lock_or_disconnect() {
    let mut wallet = local_wallet();
    let directory = wallet.directory.clone();
    let generation = wallet.signer_generation;
    let wallet_id = wallet.data.as_ref().unwrap().wallets[0].id.clone();
    let last_used = wallet.unlocked[&wallet_id].last_used;
    pending_review(&mut wallet, "review-one");
    assert!(wallet.approval("review-one", generation).is_ok());
    wallet.cancel("Cancelled during native review");
    pending_review(&mut wallet, "review-two");
    assert!(wallet.approval("review-one", generation).is_err());
    assert!(wallet.approval("review-two", generation).is_ok());
    assert_eq!(wallet.unlocked[&wallet_id].last_used, last_used);
    wallet.lock_all("Screen locked during native review");
    assert!(wallet.approval("review-two", generation).is_err());
    assert!(wallet.unlocked.is_empty());
    assert!(wallet.status().connected);
    assert!(wallet.check_signer_generation(generation).is_err());
    pending_review(&mut wallet, "review-three");
    let generation = wallet.signer_generation;
    wallet.disconnect();
    assert!(wallet.approval("review-three", generation).is_err());
    assert!(wallet.check_signer_generation(generation).is_err());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn explicit_rejection_is_unsigned_and_does_not_change_signing_authority() {
    let mut wallet = local_wallet();
    let wallet_id = wallet.data.as_ref().unwrap().wallets[0].id.clone();
    let generation = wallet.signer_generation;
    let last_used = wallet.unlocked[&wallet_id].last_used;
    pending_review(&mut wallet, "cancel-unlock");
    let (response, receiver) = oneshot::channel();
    wallet.pending.as_mut().unwrap().response = response;

    wallet.reject();

    assert_eq!(receiver.blocking_recv().unwrap(), Ok(None));
    assert!(wallet.pending.is_none());
    assert_eq!(wallet.signer_generation, generation);
    assert_eq!(wallet.unlocked[&wallet_id].last_used, last_used);
    assert!(wallet.status().connected);
    pending_review(&mut wallet, "fresh-request");
    assert!(wallet.approval("fresh-request", generation).is_ok());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn transaction_unlock_context_checks_phase_request_selection_and_generation() {
    let mut wallet = local_wallet();
    let generation = wallet.signer_generation;
    let active = wallet.active_selection();
    let wallet_id = active.0.as_deref().unwrap();
    let identity = active.1.as_deref().unwrap();
    let initial = PendingPhase::UnlockForReview(generation);
    wallet.unlocked.clear();
    pending_review(&mut wallet, "original");
    assert!(wallet
        .check_request_unlock("original", generation, initial)
        .is_err());
    wallet.pending.as_mut().unwrap().phase = initial;
    assert!(wallet
        .check_request_unlock("original", generation, initial)
        .is_ok());
    assert!(wallet.check_settings_unlock(generation, &active).is_err());

    wallet.reject();
    pending_review(&mut wallet, "retry");
    wallet.pending.as_mut().unwrap().phase = initial;
    assert!(wallet
        .check_request_unlock("original", generation, initial)
        .is_err());
    assert!(wallet
        .check_request_unlock("retry", generation, PendingPhase::Approved(generation))
        .is_err());
    assert!(wallet
        .check_request_unlock("retry", generation, initial)
        .is_ok());

    let authenticated = wallet
        .begin_wallet_unlock(wallet_id)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    wallet.select_account(wallet_id, identity).unwrap();
    assert!(wallet
        .check_request_unlock("retry", generation, initial)
        .is_err());
    drop(authenticated);
    assert!(!wallet.signer_is_live());
    fs::remove_dir_all(wallet.directory).unwrap();
}

fn pending_draft(wallet: &mut Wallet, request_id: &str) {
    pending_review(wallet, request_id);
    let pending = wallet.pending.as_mut().unwrap();
    pending.bytes[72..76].fill(0);
    pending.summary = transaction::decode(&pending.bytes, request_id.into()).unwrap();
    pending.tick_offset = Some(34);
}

#[test]
fn initial_draft_unlock_requires_password_then_opens_review_without_approval() {
    let mut wallet = local_wallet();
    let wallet_id = wallet.active_selection().0.clone().unwrap();
    let active = wallet.active_selection();
    let generation = wallet.signer_generation;
    wallet.unlocked.clear();
    pending_draft(&mut wallet, "initial-unlock");
    let (response, mut receiver) = oneshot::channel();
    let pending = wallet.pending.as_mut().unwrap();
    pending.phase = PendingPhase::UnlockForReview(generation);
    pending.response = response;
    let original = pending.bytes.clone();
    assert_eq!(
        wallet.pending.as_ref().unwrap().phase,
        PendingPhase::UnlockForReview(generation)
    );
    assert!(wallet.review("initial-unlock", generation).is_err());
    assert!(wallet
        .pending
        .as_ref()
        .unwrap()
        .approved_generation()
        .is_err());
    assert!(wallet
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock("wrong-password")
        .is_err());
    assert_eq!(
        wallet.pending.as_ref().unwrap().phase,
        PendingPhase::UnlockForReview(generation)
    );
    assert!(matches!(
        receiver.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));

    let authenticated = wallet
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    wallet
        .finish_wallet_unlock(&wallet_id, authenticated, false, None)
        .unwrap();
    assert_eq!(
        wallet
            .finish_request_unlock("initial-unlock", generation, &active)
            .unwrap(),
        PendingPhase::Review
    );
    let pending = wallet.review("initial-unlock", generation + 1).unwrap();
    assert_eq!(pending.bytes, original);
    assert_eq!(pending.summary.tick, 0);
    assert!(pending.approved_generation().is_err());
    assert!(matches!(
        receiver.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    assert_eq!(wallet.pending.as_ref().unwrap().phase, PendingPhase::Review);
    let last_used = wallet.unlocked[&wallet_id].last_used;
    assert!(wallet.signer_is_live());
    wallet.review("initial-unlock", generation + 1).unwrap();
    assert_eq!(wallet.unlocked[&wallet_id].last_used, last_used);
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn initial_escrow_auth_waits_for_canonical_review_before_confirmation() {
    let mut wallet = local_wallet();
    let wallet_id = wallet.active_selection().0.clone().unwrap();
    let active = wallet.active_selection();
    let generation = wallet.signer_generation;
    wallet.unlocked.clear();
    pending_draft(&mut wallet, "loading-escrow");
    let fixtures: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/frontend-transactions.json"
    ))
    .unwrap();
    let fixture = fixtures
        .as_array()
        .unwrap()
        .iter()
        .find(|fixture| fixture["name"] == "Escrow 2")
        .unwrap();
    let mut bytes = STANDARD
        .decode(fixture["transaction"].as_str().unwrap())
        .unwrap();
    bytes[..32].copy_from_slice(&wallet.pending.as_ref().unwrap().bytes[..32]);
    bytes[72..76].fill(0);
    let pending = wallet.pending.as_mut().unwrap();
    pending.summary = transaction::decode(&bytes, "loading-escrow".into()).unwrap();
    pending.bytes = bytes;
    pending.phase = PendingPhase::UnlockForReview(generation);
    let authenticated = wallet
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    wallet
        .finish_wallet_unlock(&wallet_id, authenticated, false, None)
        .unwrap();
    assert_eq!(
        wallet
            .finish_request_unlock("loading-escrow", generation, &active)
            .unwrap(),
        PendingPhase::Review
    );
    assert!(wallet.signer_is_live());
    assert!(wallet.request("loading-escrow", generation + 1).is_ok());
    assert!(wallet.review("loading-escrow", generation + 1).is_err());
    let last_used = wallet.unlocked[&wallet_id].last_used;
    let _ = wallet.status();
    assert!(!wallet.pending.as_ref().unwrap().review_ready());
    assert!(wallet
        .review_for_confirmation("loading-escrow", generation + 1)
        .is_err());
    assert_eq!(wallet.unlocked[&wallet_id].last_used, last_used);
    assert!(wallet
        .pending
        .as_ref()
        .unwrap()
        .approved_generation()
        .is_err());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn initial_unlock_cancel_and_invalidation_never_authorize_or_schedule_the_draft() {
    let mut wallet = local_wallet();
    let active = wallet.active_selection();
    let generation = wallet.signer_generation;
    wallet.unlocked.clear();
    pending_draft(&mut wallet, "cancel-before-review");
    let (response, receiver) = oneshot::channel();
    let pending = wallet.pending.as_mut().unwrap();
    pending.phase = PendingPhase::UnlockForReview(generation);
    pending.response = response;
    assert_eq!(pending.summary.tick, 0);
    assert!(wallet.review("cancel-before-review", generation).is_err());
    wallet.reject();
    assert_eq!(receiver.blocking_recv().unwrap(), Ok(None));
    assert!(wallet.pending.is_none());
    assert!(!wallet.signer_is_live());

    pending_draft(&mut wallet, "os-lock");
    wallet.pending.as_mut().unwrap().phase = PendingPhase::UnlockForReview(generation);
    wallet.lock_all("OS lock during initial password");
    assert!(wallet
        .check_request_unlock(
            "os-lock",
            generation,
            PendingPhase::UnlockForReview(generation)
        )
        .is_err());
    assert!(wallet.pending.is_none());
    let generation = wallet.signer_generation;
    pending_draft(&mut wallet, "selection-change");
    wallet.pending.as_mut().unwrap().phase = PendingPhase::UnlockForReview(generation);
    wallet
        .select_account(active.0.as_deref().unwrap(), active.1.as_deref().unwrap())
        .unwrap();
    assert!(wallet
        .check_request_unlock(
            "selection-change",
            generation,
            PendingPhase::UnlockForReview(generation)
        )
        .is_err());
    assert!(wallet.pending.is_none());
    let generation = wallet.signer_generation;
    pending_draft(&mut wallet, "file-change");
    wallet.pending.as_mut().unwrap().phase = PendingPhase::UnlockForReview(generation);
    let wallet_id = active.0.unwrap();
    let path =
        storage::managed_wallet_path(&wallet.directory, wallet.wallet_info(&wallet_id).unwrap())
            .unwrap();
    fs::write(path, b"changed wallet file").unwrap();
    assert!(wallet.request("file-change", generation).is_err());
    assert!(wallet.begin_wallet_unlock(&wallet_id).is_ok());
    assert!(wallet.pending.is_none());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn draft_review_outlives_idle_keys_and_requires_unlock_after_confirmation() {
    let mut wallet = local_wallet();
    let wallet_id = wallet.active_selection().0.clone().unwrap();
    let active = wallet.active_selection();
    let generation = wallet.signer_generation;
    pending_draft(&mut wallet, "draft");
    wallet.unlocked.get_mut(&wallet_id).unwrap().last_used =
        Instant::now() - DEFAULT_SIGNER_IDLE - Duration::from_secs(1);
    assert!(wallet.review("draft", generation).is_ok());
    assert!(wallet.approval("draft", generation).is_err());
    assert!(wallet.expire_signers(Instant::now()));
    assert!(wallet.unlocked.is_empty());
    assert!(wallet.pending.is_some());
    assert_eq!(wallet.pending.as_ref().unwrap().phase, PendingPhase::Review);
    assert_eq!(wallet.signer_generation, generation);

    assert!(wallet.confirm_review("draft", generation).unwrap());
    assert_eq!(
        wallet.pending.as_ref().unwrap().phase,
        PendingPhase::Approved(generation)
    );
    let authenticated = wallet
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    wallet
        .finish_wallet_unlock(&wallet_id, authenticated, false, None)
        .unwrap();
    wallet
        .finish_request_unlock("draft", generation, &active)
        .unwrap();
    assert!(wallet.approval("draft", generation + 1).is_ok());
    assert_eq!(wallet.pending.as_ref().unwrap().summary.tick, 0);
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn fixed_tick_expiry_at_confirmation_revokes_before_the_idle_worker_runs() {
    let mut wallet = local_wallet();
    let wallet_id = wallet.profile_id.clone().unwrap();
    let generation = wallet.signer_generation;
    pending_review(&mut wallet, "fixed-tick");
    let (response, receiver) = oneshot::channel();
    wallet.pending.as_mut().unwrap().response = response;
    wallet.unlocked.get_mut(&wallet_id).unwrap().last_used =
        Instant::now() - DEFAULT_SIGNER_IDLE - Duration::from_secs(1);

    assert_eq!(
        wallet.confirm_review("fixed-tick", generation),
        Err(SIGNER_IDLE_ERROR.into())
    );
    assert_eq!(
        receiver.blocking_recv().unwrap(),
        Err(SIGNER_IDLE_ERROR.into())
    );
    assert!(wallet.pending.is_none());
    assert!(wallet.unlocked.is_empty());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn draft_scheduling_changes_only_tick_and_exact_tick_requests_stay_immutable() {
    let mut wallet = local_wallet();
    pending_draft(&mut wallet, "draft");
    let fixtures: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/frontend-transactions.json"
    ))
    .unwrap();
    let bid = fixtures
        .as_array()
        .unwrap()
        .iter()
        .find(|fixture| fixture["name"] == "AddToBidOrder")
        .unwrap();
    let mut bytes = STANDARD
        .decode(bid["transaction"].as_str().unwrap())
        .unwrap();
    bytes[..32].copy_from_slice(&wallet.pending.as_ref().unwrap().bytes[..32]);
    bytes[72..76].fill(0);
    let pending = wallet.pending.as_mut().unwrap();
    pending.summary = transaction::decode(&bytes, "draft".into()).unwrap();
    pending.bytes = bytes;
    let original = pending.bytes.clone();
    let scheduled = pending.signing_bytes(500).unwrap();
    assert_eq!(&scheduled[..72], &original[..72]);
    assert_eq!(&scheduled[76..], &original[76..]);
    assert_eq!(
        u32::from_le_bytes(scheduled[72..76].try_into().unwrap()),
        534
    );
    assert_eq!(pending.bytes, original);
    assert!(pending.signing_bytes(u32::MAX - 10).is_err());

    wallet.reject();
    pending_review(&mut wallet, "exact");
    let pending = wallet.pending.as_ref().unwrap();
    assert_eq!(pending.signing_bytes(99).unwrap(), pending.bytes);
    assert!(pending.signing_bytes(100).is_err());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn confirmed_draft_unlock_cannot_follow_replacement_lock_selection_or_file_changes() {
    let mut wallet = local_wallet();
    let active = wallet.active_selection();
    let generation = wallet.signer_generation;
    pending_draft(&mut wallet, "original");
    wallet.pending.as_mut().unwrap().phase = PendingPhase::Approved(generation);
    wallet.reject();
    pending_draft(&mut wallet, "replacement");
    assert!(wallet
        .finish_request_unlock("original", generation, &active)
        .is_err());
    wallet.lock_all("OS lock");
    assert!(wallet.pending.is_none());
    assert!(wallet
        .finish_request_unlock("replacement", generation, &active)
        .is_err());

    pending_draft(&mut wallet, "selection");
    let generation = wallet.signer_generation;
    wallet
        .select_account(active.0.as_deref().unwrap(), active.1.as_deref().unwrap())
        .unwrap();
    assert!(wallet.review("selection", generation).is_err());
    pending_draft(&mut wallet, "file");
    let generation = wallet.signer_generation;
    let wallet_id = active.0.unwrap();
    let path =
        storage::managed_wallet_path(&wallet.directory, wallet.wallet_info(&wallet_id).unwrap())
            .unwrap();
    fs::write(path, b"changed wallet file").unwrap();
    assert!(wallet.review("file", generation).is_err());
    assert!(wallet.begin_wallet_unlock(&wallet_id).is_ok());
    assert!(wallet.pending.is_none());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn draft_unlock_requires_the_expected_generation_and_approved_phase() {
    let mut wallet = local_wallet();
    let wallet_id = wallet.active_selection().0.clone().unwrap();
    let active = wallet.active_selection();
    let generation = wallet.signer_generation;
    pending_draft(&mut wallet, "draft");
    let authenticated = wallet
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    wallet
        .finish_wallet_unlock(&wallet_id, authenticated, false, None)
        .unwrap();
    assert!(wallet
        .finish_request_unlock("draft", generation, &active)
        .is_err());
    wallet.pending.as_mut().unwrap().phase = PendingPhase::Approved(generation);
    wallet.signer_generation += 1;
    assert!(wallet
        .finish_request_unlock("draft", generation, &active)
        .is_err());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn native_review_expires_without_renewing_the_signer() {
    let mut wallet = local_wallet();
    let wallet_id = wallet.data.as_ref().unwrap().wallets[0].id.clone();
    pending_review(&mut wallet, "review");
    let generation = wallet.signer_generation;
    wallet.unlocked.get_mut(&wallet_id).unwrap().last_used = Instant::now() - DEFAULT_SIGNER_IDLE;
    let expired = wallet.unlocked[&wallet_id].last_used;
    assert!(wallet.approval("review", generation).is_err());
    assert_eq!(wallet.unlocked[&wallet_id].last_used, expired);
    wallet.expire_signers(Instant::now());
    assert!(wallet.pending.is_none());
    assert!(wallet.unlocked.is_empty());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn edited_seed_persistence_keeps_the_final_address_and_refuses_expired_signers() {
    let mut wallet = local_wallet();
    let directory = wallet.directory.clone();
    let wallet_id = wallet.data.as_ref().unwrap().wallets[0].id.clone();
    let final_seed = [b'c'; 55];
    let identity = keys::identity(&keys::public_key(&final_seed).unwrap());
    wallet
        .add_seed(
            wallet_id.clone(),
            ProtectedBytes::from_slice(&final_seed).unwrap(),
            "Edited".into(),
        )
        .unwrap();
    let restored = Wallet::load(directory.clone()).unwrap();
    let mut unlocked = restored
        .unlock_saved_wallet(&wallet_id, "synthetic-wallet-password")
        .unwrap();
    unlocked
        .seed(&identity)
        .unwrap()
        .with_read(|bytes| {
            assert_eq!(bytes, &final_seed);
            Ok(())
        })
        .unwrap();
    let saved = fs::read(directory.join("settings.json")).unwrap();
    wallet.unlocked.get_mut(&wallet_id).unwrap().last_used = Instant::now() - DEFAULT_SIGNER_IDLE;
    assert!(wallet
        .add_seed(
            wallet_id,
            ProtectedBytes::from_slice(&[b'd'; 55]).unwrap(),
            "Expired".into()
        )
        .is_err());
    assert_eq!(fs::read(directory.join("settings.json")).unwrap(), saved);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn seed_backup_reauthentication_does_not_install_or_renew_a_signer() {
    let mut wallet = local_wallet();
    let directory = wallet.directory.clone();
    let data = wallet.data.as_ref().unwrap();
    let wallet_id = data.wallets[0].id.clone();
    let identity = data.active_identity.clone().unwrap();
    let last_used = wallet.unlocked[&wallet_id].last_used;
    let saved = fs::read(directory.join("settings.json")).unwrap();
    assert!(wallet
        .unlock_saved_wallet(&wallet_id, "wrong password")
        .is_err());
    let mut authenticated = wallet
        .unlock_saved_wallet(&wallet_id, "synthetic-wallet-password")
        .unwrap();
    let seed = authenticated.seed(&identity).unwrap();
    drop(authenticated);
    drop(seed);
    assert_eq!(wallet.unlocked[&wallet_id].last_used, last_used);
    wallet.lock_all("Synthetic lock");
    let mut authenticated = wallet
        .unlock_saved_wallet(&wallet_id, "synthetic-wallet-password")
        .unwrap();
    assert!(authenticated.seed(&identity).is_ok());
    drop(authenticated);
    assert!(wallet.unlocked.is_empty());
    assert!(wallet.status().connected);
    assert_eq!(fs::read(directory.join("settings.json")).unwrap(), saved);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn seed_screen_completion_rejects_changed_authority_or_account() {
    let mut wallet = local_wallet();
    let directory = wallet.directory.clone();
    let generation = wallet.signer_generation;
    let active = wallet.active_selection();
    assert!(wallet.check_seed_context(generation, &active).is_ok());
    wallet.data.as_mut().unwrap().active_identity = Some("different selection".into());
    assert!(wallet.check_seed_context(generation, &active).is_err());
    wallet.data.as_mut().unwrap().active_identity = active.1.clone();
    wallet.lock_all("Synthetic OS lock during seed review");
    assert!(wallet.check_seed_context(generation, &active).is_err());
    let generation = wallet.signer_generation;
    assert!(wallet.check_seed_context(generation, &active).is_ok());
    wallet.disconnect();
    assert!(wallet.check_seed_context(generation, &active).is_err());
    fs::remove_dir_all(directory).unwrap();
}
fn local_wallet() -> Wallet {
    let directory = std::env::temp_dir().join(format!("qubicswap-data-test-{}", id().unwrap()));
    let mut wallet = Wallet::load(directory).unwrap();
    wallet
        .add_wallet(
            "Synthetic data".into(),
            wallet_crypto::new(
                "synthetic-wallet-password",
                keys::random_seed().unwrap(),
                "Account 1".into(),
            )
            .unwrap(),
        )
        .unwrap();
    wallet
}

#[test]
fn profile_rename_persists_only_the_active_profile_display_name() {
    let mut wallet = local_wallet();
    let target = wallet
        .wallet_info(wallet.session().unwrap())
        .unwrap()
        .clone();
    let sibling = wallet
        .unlock_saved_wallet(&target.id, "synthetic-wallet-password")
        .unwrap();
    wallet.save_other_profile("Another profile", sibling, "synthetic-wallet-password");
    let other = wallet.data.as_ref().unwrap().wallets[1].clone();
    let original = wallet.read_wallet_file(&target.id).unwrap();
    let selection = wallet.active_selection();
    let generation = wallet.signer_generation;
    let last_used = wallet.unlocked[&target.id].last_used;

    assert!(wallet.rename_profile(&other.id, "Foreign name").is_err());
    assert!(wallet.rename_profile(&target.id, "  ").is_err());
    wallet.rename_profile(&target.id, "  Renamed  ").unwrap();

    assert_eq!(wallet.status().wallets[0].info.name, "Renamed");
    assert_eq!(wallet.active_selection(), selection);
    assert_eq!(wallet.signer_generation, generation);
    assert_eq!(wallet.unlocked[&target.id].last_used, last_used);
    assert_eq!(wallet.read_wallet_file(&target.id).unwrap(), original);

    let mut reread = Wallet::load(wallet.directory.clone()).unwrap();
    assert!(reread.rename_profile(&target.id, "Signed out").is_err());
    let saved = reread.wallet_info(&target.id).unwrap();
    assert_eq!(saved.name, "Renamed");
    assert_eq!(saved.file_name, target.file_name);
    assert_eq!(saved.file_hash, target.file_hash);
    assert_eq!(reread.wallet_info(&other.id).unwrap().name, other.name);
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn profile_rename_retries_a_failed_settings_write_without_a_signer_or_wallet_file() {
    let mut wallet = local_wallet();
    let (wallet_id, identity) = wallet.active_selection();
    let (wallet_id, identity) = (wallet_id.unwrap(), identity.unwrap());
    let (encrypted, account) = account_removal(&wallet, &wallet_id, &identity);
    wallet
        .finish_account_removal(
            wallet.signer_generation,
            &wallet.active_selection(),
            &wallet_id,
            &account,
            encrypted,
        )
        .unwrap();
    let target = wallet.wallet_info(&wallet_id).unwrap();
    let path = storage::managed_wallet_path(&wallet.directory, target).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(wallet.active_selection(), (None, None));
    assert!(wallet.unlocked.is_empty());

    let temp_settings = wallet.directory.join("settings.tmp");
    fs::create_dir(&temp_settings).unwrap();
    wallet
        .rename_profile(&wallet_id, " Synthetic data ")
        .unwrap();
    assert!(wallet.rename_profile(&wallet_id, "Renamed").is_err());
    assert_eq!(wallet.status().wallets[0].info.name, "Synthetic data");
    fs::remove_dir(temp_settings).unwrap();

    wallet.rename_profile(&wallet_id, "Renamed").unwrap();
    assert_eq!(wallet.status().wallets[0].info.name, "Renamed");
    assert!(!path.exists());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn external_imports_become_managed_v3_wallets() {
    let directory = std::env::temp_dir().join(format!("qubicswap-import-test-{}", id().unwrap()));
    let mut wallet = Wallet::load(directory.clone()).unwrap();
    for (name, bytes) in [
        (
            "Official-v3",
            include_bytes!("../../tests/fixtures/official-v3.qubic-vault").as_slice(),
        ),
        (
            "Official-legacy",
            include_bytes!("../../tests/fixtures/official-legacy.qubic-vault").as_slice(),
        ),
        (
            "Qubic-NET",
            include_bytes!("../../tests/fixtures/dotnet-v2.dat").as_slice(),
        ),
    ] {
        let imported = wallet_crypto::import(bytes, "test1234").unwrap();
        let expected = imported.encode();
        assert_eq!(expected[0], 3);
        wallet.add_wallet(name.into(), imported).unwrap();
        wallet.disconnect();
        assert_eq!(
            fs::read(
                directory
                    .join("wallets")
                    .join(format!("{name}.qubic-wallet"))
            )
            .unwrap(),
            expected
        );
    }
    let reopened = Wallet::load(directory.clone()).unwrap();
    assert_eq!(reopened.data.as_ref().unwrap().wallet_data.len(), 3);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn backup_copy_preserves_file_password_accounts_and_signer_deadlines() {
    let mut w = local_wallet();
    let target = w.data.as_ref().unwrap().wallets[0].id.clone();
    w.add_seed(
        target.clone(),
        keys::random_seed().unwrap(),
        "Second account".into(),
    )
    .unwrap();
    w.save_other_profile(
        "Other wallet",
        wallet_crypto::new(
            "other-wallet-password",
            keys::random_seed().unwrap(),
            "Other account".into(),
        )
        .unwrap(),
        "synthetic-wallet-password",
    );
    let data = w.data.as_ref().unwrap().clone();
    let target_path = storage::managed_wallet_path(&w.directory, &data.wallets[0]).unwrap();
    let other_path = storage::managed_wallet_path(&w.directory, &data.wallets[1]).unwrap();
    let source = fs::read(&target_path).unwrap();
    let other = fs::read(&other_path).unwrap();
    let settings = fs::read(w.directory.join("settings.json")).unwrap();
    let deadlines: HashMap<_, _> = w
        .unlocked
        .iter()
        .map(|(id, signer)| (id.clone(), signer.last_used))
        .collect();
    let destination = w.directory.join("external-copy.qubic-wallet");
    let generation = w.signer_generation;
    let hash = &data.wallets[0].file_hash;
    w.save_backup_copy(generation, &target, hash, &destination)
        .unwrap();
    assert_eq!(fs::read(&destination).unwrap(), source);
    for (id, deadline) in deadlines {
        assert_eq!(w.unlocked[&id].last_used, deadline);
    }
    assert_eq!(w.signer_generation, generation);

    w.lock_all("Synthetic lock");
    fs::write(&destination, b"previous backup").unwrap();
    w.save_backup_copy(w.signer_generation, &target, hash, &destination)
        .unwrap();
    assert!(w.unlocked.is_empty());
    assert!(w.status().connected);
    let copy = fs::read(&destination).unwrap();
    assert_eq!(copy, source);
    let restored = wallet_crypto::unlock(&copy, "synthetic-wallet-password").unwrap();
    assert_eq!(restored.accounts().len(), 2);
    assert!(wallet_crypto::unlock(&copy, "a different password").is_err());
    assert_eq!(fs::read(&target_path).unwrap(), source);
    assert_eq!(fs::read(&other_path).unwrap(), other);
    assert_eq!(
        fs::read(w.directory.join("settings.json")).unwrap(),
        settings
    );
    fs::remove_dir_all(&w.directory).unwrap();
}

#[test]
fn backup_copy_rejects_stale_session_changed_missing_and_reserved_files() {
    let mut w = local_wallet();
    let info = w.data.as_ref().unwrap().wallets[0].clone();
    let source_path = storage::managed_wallet_path(&w.directory, &info).unwrap();
    let source = fs::read(&source_path).unwrap();
    let destination = w.directory.join("existing-copy.qubic-wallet");
    fs::write(&destination, b"previous backup").unwrap();
    let generation = w.signer_generation;
    w.lock_all("Synthetic lock during picker");
    assert!(w
        .save_backup_copy(generation, &info.id, &info.file_hash, &destination)
        .is_err());
    w.disconnect();
    assert!(w
        .begin_profile_management(&info.id)
        .unwrap()
        .unlock("wrong password")
        .is_err());
    let hash = w.profile_management_hash(&info.id, "synthetic-wallet-password");
    assert!(w.profile_id.is_none() && w.unlocked.is_empty());
    w.save_backup_copy(w.signer_generation, &info.id, &hash, &destination)
        .unwrap();
    assert_eq!(fs::read(&destination).unwrap(), source);
    fs::write(&destination, b"previous backup").unwrap();
    w.connect_for_test(&info.id, "synthetic-wallet-password")
        .unwrap();
    w.lock_all("Synthetic lock");

    assert!(w
        .save_backup_copy(
            w.signer_generation,
            "unknown",
            &info.file_hash,
            &destination
        )
        .is_err());
    fs::write(&source_path, b"external replacement").unwrap();
    assert!(w
        .save_backup_copy(w.signer_generation, &info.id, &info.file_hash, &destination)
        .unwrap_err()
        .contains("changed"));
    fs::remove_file(&source_path).unwrap();
    assert!(w
        .save_backup_copy(w.signer_generation, &info.id, &info.file_hash, &destination)
        .unwrap_err()
        .contains("missing"));
    assert_eq!(fs::read(&destination).unwrap(), b"previous backup");
    fs::write(&source_path, &source).unwrap();
    let settings = fs::read(w.directory.join("settings.json")).unwrap();
    for path in [&source_path, &w.directory.join("settings.json")] {
        assert!(w
            .save_backup_copy(w.signer_generation, &info.id, &info.file_hash, path)
            .unwrap_err()
            .contains("reserved"));
    }
    assert_eq!(fs::read(&source_path).unwrap(), source);
    assert_eq!(
        fs::read(w.directory.join("settings.json")).unwrap(),
        settings
    );
    assert!(w.unlocked.is_empty());
    fs::remove_dir_all(&w.directory).unwrap();
}

const CHANGED_WALLET_PASSWORD: &str = "Cobalt!7Otter#94River";

#[test]
fn account_rename_persists_only_the_target_and_keeps_selection_and_signer_deadlines() {
    let mut wallet = local_wallet();
    let target = wallet.data.as_ref().unwrap().wallets[0].id.clone();
    let identity = wallet.active_selection().1.unwrap();
    wallet
        .add_seed(
            target.clone(),
            ProtectedBytes::from_slice(&[b'b'; 55]).unwrap(),
            "Other account".into(),
        )
        .unwrap();
    let original = wallet.read_wallet_file(&target).unwrap();
    wallet.save_other_profile(
        "Duplicate identities",
        wallet_crypto::unlock(&original, "synthetic-wallet-password").unwrap(),
        "synthetic-wallet-password",
    );
    let other = wallet.data.as_ref().unwrap().wallets[1].id.clone();
    let before = wallet.data.as_ref().unwrap().clone();
    let selection = wallet.active_selection();
    let generation = wallet.signer_generation;
    let deadlines: Vec<_> = wallet
        .unlocked
        .iter()
        .map(|(id, signer)| (id.clone(), signer.last_used))
        .collect();
    let expected = wallet
        .unlocked
        .get_mut(&target)
        .unwrap()
        .wallet
        .sign(&identity, &[1; 80])
        .unwrap();
    wallet
        .rename_account(&target, &identity, "  Renamed  ".into())
        .unwrap();
    assert_eq!(wallet.active_selection(), selection);
    assert_eq!(wallet.signer_generation, generation);
    assert!(wallet.status().connected);
    for (id, deadline) in deadlines {
        assert_eq!(wallet.unlocked[&id].last_used, deadline);
    }
    for (old, new) in before
        .accounts
        .iter()
        .zip(&wallet.data.as_ref().unwrap().accounts)
    {
        assert_eq!(old.identity, new.identity);
        assert_eq!(old.wallet_id, new.wallet_id);
        assert_eq!(old.watch_only, new.watch_only);
        assert_eq!(
            new.name,
            if old.wallet_id == target && old.identity == identity {
                "Renamed"
            } else {
                &old.name
            }
        );
    }
    assert_eq!(wallet.read_wallet_file(&other).unwrap(), original);
    let encrypted = wallet.read_wallet_file(&target).unwrap();
    assert_ne!(encrypted, original);
    assert_eq!(wallet.unlocked[&target].wallet.encode(), encrypted);
    assert_eq!(
        wallet.unlocked[&target]
            .wallet
            .accounts()
            .iter()
            .find(|account| account.identity == identity)
            .unwrap()
            .name,
        "Renamed"
    );
    assert_eq!(
        wallet
            .unlocked
            .get_mut(&target)
            .unwrap()
            .wallet
            .sign(&identity, &[1; 80])
            .unwrap(),
        expected
    );
    let mut imported = wallet_crypto::import(&encrypted, "synthetic-wallet-password").unwrap();
    assert_eq!(
        imported
            .accounts()
            .iter()
            .find(|account| account.identity == identity)
            .unwrap()
            .name,
        "Renamed"
    );
    assert_eq!(imported.sign(&identity, &[1; 80]).unwrap(), expected);
    let restored = Wallet::load(wallet.directory.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&restored.data.as_ref().unwrap().accounts).unwrap(),
        serde_json::to_value(&wallet.data.as_ref().unwrap().accounts).unwrap()
    );
    assert!(restored.check_wallet_file(&target).is_ok());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn account_rename_rejects_invalid_names_accounts_and_unavailable_authority_without_writes() {
    let mut wallet = local_wallet();
    let target = wallet.data.as_ref().unwrap().wallets[0].clone();
    let identity = wallet.active_selection().1.unwrap();
    let path = storage::managed_wallet_path(&wallet.directory, &target).unwrap();
    let original = fs::read(&path).unwrap();
    let settings = fs::read(wallet.directory.join("settings.json")).unwrap();
    let deadline = wallet.unlocked[&target.id].last_used;
    assert!(wallet
        .rename_account(&target.id, &identity, " \n ".into())
        .unwrap_err()
        .contains("Name is required"));
    assert!(wallet
        .rename_account(&target.id, "unknown", "Name".into())
        .is_err());
    assert!(wallet
        .rename_account("unknown", &identity, "Name".into())
        .is_err());
    wallet.profile_id = None;
    assert!(wallet
        .rename_account(&target.id, &identity, "Name".into())
        .is_err());
    wallet.profile_id = Some(target.id.clone());
    assert_eq!(wallet.unlocked[&target.id].last_used, deadline);
    wallet.unlocked.get_mut(&target.id).unwrap().last_used = Instant::now() - DEFAULT_SIGNER_IDLE;
    let expired = wallet.unlocked[&target.id].last_used;
    assert!(wallet
        .rename_account(&target.id, &identity, "Name".into())
        .is_err());
    assert_eq!(wallet.unlocked[&target.id].last_used, expired);
    wallet.unlocked.get_mut(&target.id).unwrap().last_used = deadline;
    let mut changed = original.clone();
    changed[61] ^= 1;
    fs::write(&path, &changed).unwrap();
    assert!(wallet
        .rename_account(&target.id, &identity, "Name".into())
        .unwrap_err()
        .contains("Wallet file changed"));
    assert_eq!(fs::read(&path).unwrap(), changed);
    fs::remove_file(&path).unwrap();
    assert!(wallet
        .rename_account(&target.id, &identity, "Name".into())
        .unwrap_err()
        .contains("Wallet file is missing"));
    assert!(!path.exists());
    fs::write(&path, &original).unwrap();
    wallet.unlocked.remove(&target.id);
    assert!(wallet
        .rename_account(&target.id, &identity, "Name".into())
        .is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(
        fs::read(wallet.directory.join("settings.json")).unwrap(),
        settings
    );
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn account_rename_settings_failure_keeps_the_updated_file_and_requires_target_reload() {
    let mut wallet = local_wallet();
    let target = wallet.data.as_ref().unwrap().wallets[0].id.clone();
    let identity = wallet.active_selection().1.unwrap();
    wallet.save_other_profile(
        "Other wallet",
        wallet_crypto::unlock(
            &wallet.read_wallet_file(&target).unwrap(),
            "synthetic-wallet-password",
        )
        .unwrap(),
        "synthetic-wallet-password",
    );
    let other = wallet.data.as_ref().unwrap().wallets[1].id.clone();
    let original = wallet.read_wallet_file(&target).unwrap();
    let settings = fs::read(wallet.directory.join("settings.json")).unwrap();
    let selection = wallet.active_selection();
    fs::create_dir(wallet.directory.join("settings.tmp")).unwrap();
    let error = wallet
        .rename_account(&target, &identity, "Renamed".into())
        .unwrap_err();
    assert!(error.contains("Account renamed in the encrypted wallet file"));
    assert!(!wallet.unlocked.contains_key(&target));
    assert_eq!(wallet.active_selection(), selection);
    assert!(wallet.status().connected);
    assert_eq!(wallet.data.as_ref().unwrap().accounts[0].name, "Account 1");
    assert_eq!(
        fs::read(wallet.directory.join("settings.json")).unwrap(),
        settings
    );
    let encrypted = wallet.read_wallet_file(&target).unwrap();
    assert_ne!(encrypted, original);
    assert_eq!(
        wallet_crypto::unlock(&encrypted, "synthetic-wallet-password")
            .unwrap()
            .accounts()[0]
            .name,
        "Renamed"
    );
    assert_eq!(wallet.read_wallet_file(&other).unwrap(), original);
    fs::remove_dir(wallet.directory.join("settings.tmp")).unwrap();
    let authenticated = wallet
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    wallet
        .finish_wallet_unlock(&target, authenticated, false, None)
        .unwrap();
    assert_eq!(
        wallet
            .data
            .as_ref()
            .unwrap()
            .accounts
            .iter()
            .find(|account| account.wallet_id == target && account.identity == identity)
            .unwrap()
            .name,
        "Renamed"
    );
    assert!(wallet.check_wallet_file(&target).is_ok());
    assert_eq!(
        Wallet::load(wallet.directory.clone())
            .unwrap()
            .data
            .unwrap()
            .accounts
            .iter()
            .find(|account| account.wallet_id == target && account.identity == identity)
            .unwrap()
            .name,
        "Renamed"
    );
    fs::remove_dir_all(wallet.directory).unwrap();
}

fn password_change_ciphertext(wallet: &Wallet, wallet_id: &str, old_password: &str) -> Vec<u8> {
    let mut authenticated = wallet
        .saved_wallet_file(wallet_id)
        .unwrap()
        .unlock(old_password)
        .unwrap();
    encrypt_with_new_password(&mut authenticated, CHANGED_WALLET_PASSWORD, None).unwrap()
}

fn account_removal(
    wallet: &Wallet,
    wallet_id: &str,
    identity: &str,
) -> (Vec<u8>, wallet_crypto::Account) {
    wallet
        .saved_wallet_file(wallet_id)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap()
        .prepare_account_removal(identity)
        .unwrap()
}

#[test]
fn account_removal_preserves_other_accounts_duplicate_identities_wallets_and_backups() {
    let mut w = local_wallet();
    let target = w.data.as_ref().unwrap().wallets[0].id.clone();
    let removed = w.data.as_ref().unwrap().accounts[0].identity.clone();
    w.add_seed(
        target.clone(),
        ProtectedBytes::from_slice(&[b'b'; 55]).unwrap(),
        "Kept".into(),
    )
    .unwrap();
    let original =
        storage::read_wallet_file(&w.directory, &w.data.as_ref().unwrap().wallets[0]).unwrap();
    w.save_other_profile(
        "Other wallet",
        wallet_crypto::unlock(&original, "synthetic-wallet-password").unwrap(),
        "synthetic-wallet-password",
    );
    let other = w.data.as_ref().unwrap().wallets[1].clone();
    let other_bytes = storage::read_wallet_file(&w.directory, &other).unwrap();
    let backup = w.directory.join("backup.qubic-wallet");
    fs::write(&backup, &original).unwrap();
    let kept = keys::identity(&keys::public_key(&[b'b'; 55]).unwrap());
    let expected = keys::sign(&[b'b'; 55], &[1; 80]).unwrap();
    let (encrypted, account) = account_removal(&w, &target, &removed);
    w.select_account(&target, &removed).unwrap();
    pending_review(&mut w, "removed-account-review");
    w.finish_account_removal(
        w.signer_generation,
        &w.active_selection(),
        &target,
        &account,
        encrypted.clone(),
    )
    .unwrap();
    assert!(!w.unlocked.contains_key(&target));
    assert!(w.pending.is_none());
    assert_eq!(
        storage::read_wallet_file(&w.directory, &other).unwrap(),
        other_bytes
    );
    assert_eq!(fs::read(backup).unwrap(), original);
    assert_eq!(
        w.active_selection(),
        (Some(target.clone()), Some(kept.clone()))
    );
    assert!(w
        .data
        .as_ref()
        .unwrap()
        .accounts
        .iter()
        .any(|entry| entry.identity == removed && entry.wallet_id == other.id));
    let mut restored = wallet_crypto::unlock(&encrypted, "synthetic-wallet-password").unwrap();
    assert!(restored.seed(&removed).is_err());
    assert_eq!(restored.sign(&kept, &[1; 80]).unwrap(), expected);
    assert_eq!(
        Wallet::load(w.directory.clone())
            .unwrap()
            .data
            .unwrap()
            .accounts
            .len(),
        3
    );
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn removing_last_account_keeps_an_empty_wallet_usable_for_unlock_backup_import_and_creation() {
    let mut w = local_wallet();
    let target = w.data.as_ref().unwrap().wallets[0].id.clone();
    let sibling = w
        .unlock_saved_wallet(&target, "synthetic-wallet-password")
        .unwrap();
    w.save_other_profile("Another profile", sibling, "synthetic-wallet-password");
    let removed = w.data.as_ref().unwrap().accounts[0].identity.clone();
    let (encrypted, account) = account_removal(&w, &target, &removed);
    w.finish_account_removal(
        w.signer_generation,
        &w.active_selection(),
        &target,
        &account,
        encrypted.clone(),
    )
    .unwrap();
    assert_eq!(w.active_selection(), (None, None));
    assert!(w.status().connected && w.unlocked.is_empty());
    assert_eq!(
        w.status().active_wallet_id.as_deref(),
        Some(target.as_str())
    );
    assert!(w.status().accounts.is_empty() && w.status().active_identity.is_none());
    assert_eq!(w.status().wallets.len(), 1);
    let directory = w.directory.clone();
    drop(w);
    let mut w = Wallet::load(directory.clone()).unwrap();
    let generation = w.signer_generation;
    let unlocked = w
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    w.finish_wallet_unlock(&target, unlocked, true, None)
        .unwrap();
    assert!(w.check_signer_generation(generation).is_err());
    assert_eq!(
        w.status().active_wallet_id.as_deref(),
        Some(target.as_str())
    );
    let backup = directory.join("empty-backup.qubic-wallet");
    w.save_backup_copy(
        w.signer_generation,
        &target,
        &storage::ciphertext_hash(&encrypted),
        &backup,
    )
    .unwrap();
    assert_eq!(fs::read(&backup).unwrap(), encrypted);
    let imported_directory = directory.join("imported");
    let mut imported = Wallet::load(imported_directory.clone()).unwrap();
    imported
        .add_wallet(
            "Imported".into(),
            wallet_crypto::unlock(&encrypted, "synthetic-wallet-password").unwrap(),
        )
        .unwrap();
    let before_entry = {
        imported.disconnect();
        imported.signer_generation
    };
    imported
        .add_wallet(
            "Another empty wallet".into(),
            wallet_crypto::unlock(&encrypted, "synthetic-wallet-password").unwrap(),
        )
        .unwrap();
    assert_eq!(imported.data.as_ref().unwrap().wallets.len(), 2);
    assert!(imported.check_signer_generation(before_entry).is_err());
    let imported_id = imported.data.as_ref().unwrap().wallets[1].id.clone();
    assert_eq!(
        imported.status().active_wallet_id,
        Some(imported_id.clone())
    );
    assert!(imported.status().active_identity.is_none());
    imported
        .add_seed(
            imported_id.clone(),
            ProtectedBytes::from_slice(&[b'c'; 55]).unwrap(),
            "New account".into(),
        )
        .unwrap();
    assert_eq!(imported.active_selection().0, Some(imported_id));
    w.add_seed(
        target.clone(),
        ProtectedBytes::from_slice(&[b'b'; 55]).unwrap(),
        "Reused wallet".into(),
    )
    .unwrap();
    assert_eq!(w.active_selection().0, Some(target));
    assert_eq!(w.status().accounts.len(), 1);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn account_removal_rejects_stale_authority_and_preserves_the_file_until_publication() {
    let mut w = local_wallet();
    let target = w.data.as_ref().unwrap().wallets[0].clone();
    let identity = w.active_selection().1.unwrap();
    let path = storage::managed_wallet_path(&w.directory, &target).unwrap();
    let original = fs::read(&path).unwrap();
    let generation = w.signer_generation;
    let active = w.active_selection();
    let (encrypted, removed) = account_removal(&w, &target.id, &identity);
    assert!(w
        .saved_wallet_file(&target.id)
        .unwrap()
        .unlock("wrong password")
        .is_err());
    assert!(w
        .finish_account_removal(
            generation + 1,
            &active,
            &target.id,
            &removed,
            encrypted.clone()
        )
        .is_err());
    assert!(w
        .finish_account_removal(
            generation,
            &(None, None),
            &target.id,
            &removed,
            encrypted.clone()
        )
        .is_err());
    w.profile_id = None;
    assert!(w
        .finish_account_removal(generation, &active, &target.id, &removed, encrypted.clone())
        .is_err());
    w.profile_id = Some(target.id.clone());
    fs::write(&path, b"external change").unwrap();
    assert!(w
        .finish_account_removal(generation, &active, &target.id, &removed, encrypted.clone())
        .is_err());
    assert_eq!(fs::read(&path).unwrap(), b"external change");
    fs::remove_file(&path).unwrap();
    assert!(w
        .finish_account_removal(generation, &active, &target.id, &removed, encrypted.clone())
        .is_err());
    assert!(!path.exists());
    fs::write(&path, &original).unwrap();
    let permissions = fs::metadata(&path).unwrap().permissions();
    let mut readonly = permissions.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    let deadline = w.unlocked[&target.id].last_used;
    assert!(w
        .finish_account_removal(generation, &active, &target.id, &removed, encrypted)
        .is_err());
    assert_eq!(w.unlocked[&target.id].last_used, deadline);
    assert_eq!(fs::read(&path).unwrap(), original);
    fs::set_permissions(&path, permissions).unwrap();
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn account_removal_settings_failure_keeps_the_updated_file_and_reload_repairs_an_empty_cache() {
    let mut w = local_wallet();
    let target = w.data.as_ref().unwrap().wallets[0].id.clone();
    let identity = w.active_selection().1.unwrap();
    let original = w.read_wallet_file(&target).unwrap();
    let settings = fs::read(w.directory.join("settings.json")).unwrap();
    let (encrypted, removed) = account_removal(&w, &target, &identity);
    fs::create_dir(w.directory.join("settings.tmp")).unwrap();
    let error = w
        .finish_account_removal(
            w.signer_generation,
            &w.active_selection(),
            &target,
            &removed,
            encrypted,
        )
        .unwrap_err();
    assert!(error.contains("Account removed from the encrypted wallet file"));
    assert!(w.unlocked.is_empty());
    assert_eq!(
        fs::read(w.directory.join("settings.json")).unwrap(),
        settings
    );
    assert_eq!(w.data.as_ref().unwrap().accounts.len(), 1);
    fs::remove_dir(w.directory.join("settings.tmp")).unwrap();
    let authenticated = w
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    w.finish_wallet_unlock(&target, authenticated, false, None)
        .unwrap();
    assert!(w.data.as_ref().unwrap().accounts.is_empty());
    assert_eq!(w.active_selection(), (None, None));
    assert!(w.check_wallet_file(&target).is_ok());
    let reread = Wallet::load(w.directory.clone()).unwrap();
    assert!(reread.data.unwrap().accounts.is_empty());

    let path = storage::managed_wallet_path(&w.directory, w.wallet_info(&target).unwrap()).unwrap();
    fs::write(path, original).unwrap();
    let authenticated = w
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    w.finish_wallet_unlock(&target, authenticated, false, None)
        .unwrap();
    assert_eq!(w.status().active_wallet_id, Some(target.clone()));
    assert_eq!(w.status().active_identity, Some(identity.clone()));
    assert_eq!(w.active_selection(), (Some(target), Some(identity)));
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn password_change_preserves_every_account_seed_backup_and_other_wallet() {
    let mut w = local_wallet();
    w.disconnect();
    w.add_wallet(
        "Mixed wallet".into(),
        wallet_crypto::unlock(
            include_bytes!("../../tests/fixtures/valid-watch-v3.qubic-vault"),
            "test1234",
        )
        .unwrap(),
    )
    .unwrap();
    let original = w.data.clone().unwrap();
    let target = original.wallets[1].id.clone();
    let target_path = storage::managed_wallet_path(&w.directory, &original.wallets[1]).unwrap();
    let other_path = storage::managed_wallet_path(&w.directory, &original.wallets[0]).unwrap();
    let original_ciphertext = fs::read(&target_path).unwrap();
    let backup_path = w.directory.join("existing-backup.qubic-wallet");
    fs::write(&backup_path, &original_ciphertext).unwrap();
    let other_ciphertext = fs::read(&other_path).unwrap();
    let accounts = w.unlocked[&target].wallet.accounts().to_vec();
    assert!(accounts.iter().any(|account| account.watch_only));
    assert!(accounts.iter().any(|account| !account.watch_only));
    let signatures: Vec<_> = accounts
        .iter()
        .filter(|account| !account.watch_only)
        .map(|account| {
            let signature = w
                .unlocked
                .get_mut(&target)
                .unwrap()
                .wallet
                .sign(&account.identity, &[1; 80])
                .unwrap();
            (account.identity.clone(), signature)
        })
        .collect();
    let encrypted = password_change_ciphertext(&w, &target, "test1234");
    w.finish_password_change(
        w.signer_generation,
        &w.active_selection(),
        &target,
        encrypted.clone(),
    )
    .unwrap();
    assert!(!w.unlocked.contains_key(&target));
    assert_eq!(fs::read(other_path).unwrap(), other_ciphertext);
    assert_eq!(fs::read(&backup_path).unwrap(), original_ciphertext);
    assert!(wallet_crypto::unlock(&fs::read(backup_path).unwrap(), "test1234").is_ok());
    assert!(wallet_crypto::unlock(&encrypted, "test1234").is_err());
    let mut restored = wallet_crypto::unlock(&encrypted, CHANGED_WALLET_PASSWORD).unwrap();
    assert!(restored.accounts() == accounts);
    for (identity, expected) in signatures {
        assert_eq!(restored.sign(&identity, &[1; 80]).unwrap(), expected);
    }
    assert_eq!(fs::read(target_path).unwrap(), encrypted);
    assert_eq!(
        serde_json::to_value(&w.data.as_ref().unwrap().accounts).unwrap(),
        serde_json::to_value(original.accounts).unwrap()
    );
    assert!(Wallet::load(w.directory.clone())
        .unwrap()
        .check_wallet_file(&target)
        .is_ok());
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn password_change_rejects_stale_generation_selection_session_and_file() {
    let mut w = local_wallet();
    let target = w.data.as_ref().unwrap().wallets[0].id.clone();
    let path =
        storage::managed_wallet_path(&w.directory, &w.data.as_ref().unwrap().wallets[0]).unwrap();
    let original = fs::read(&path).unwrap();
    let encrypted = password_change_ciphertext(&w, &target, "synthetic-wallet-password");
    let generation = w.signer_generation;
    let active = w.active_selection();
    let other_selection = (None, None);
    assert!(w
        .finish_password_change(generation, &other_selection, &target, encrypted.clone())
        .is_err());
    w.lock_all("Synthetic OS lock during password change");
    assert!(w
        .finish_password_change(generation, &active, &target, encrypted.clone())
        .is_err());
    let generation = w.signer_generation;
    w.profile_id = None;
    assert!(w
        .finish_password_change(generation, &active, &target, encrypted.clone())
        .is_err());
    w.profile_id = Some(target.clone());
    fs::write(&path, b"external replacement").unwrap();
    assert!(w
        .finish_password_change(generation, &active, &target, encrypted.clone())
        .is_err());
    assert_eq!(fs::read(&path).unwrap(), b"external replacement");
    fs::write(&path, &original).unwrap();
    assert!(wallet_crypto::unlock(&fs::read(path).unwrap(), "synthetic-wallet-password").is_ok());
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn password_change_readonly_write_failure_preserves_old_password_and_signer_deadline() {
    let mut w = local_wallet();
    let target = w.data.as_ref().unwrap().wallets[0].id.clone();
    let path =
        storage::managed_wallet_path(&w.directory, &w.data.as_ref().unwrap().wallets[0]).unwrap();
    let original = fs::read(&path).unwrap();
    let deadline = w.unlocked[&target].last_used;
    assert!(w
        .saved_wallet_file(&target)
        .unwrap()
        .unlock("wrong old password")
        .is_err());
    assert_eq!(w.unlocked[&target].last_used, deadline);
    let encrypted = password_change_ciphertext(&w, &target, "synthetic-wallet-password");
    let permissions = fs::metadata(&path).unwrap().permissions();
    let mut readonly = permissions.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    assert!(w
        .finish_password_change(
            w.signer_generation,
            &w.active_selection(),
            &target,
            encrypted
        )
        .is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(w.unlocked[&target].last_used, deadline);
    assert!(wallet_crypto::unlock(&original, "synthetic-wallet-password").is_ok());
    assert!(wallet_crypto::unlock(&original, CHANGED_WALLET_PASSWORD).is_err());
    fs::set_permissions(path, permissions).unwrap();
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn password_change_settings_failure_keeps_new_password_and_authenticated_reload() {
    let mut w = local_wallet();
    let original = w.data.clone().unwrap();
    let target = original.wallets[0].id.clone();
    let path = storage::managed_wallet_path(&w.directory, &original.wallets[0]).unwrap();
    let settings = fs::read(w.directory.join("settings.json")).unwrap();
    let encrypted = password_change_ciphertext(&w, &target, "synthetic-wallet-password");
    fs::create_dir(w.directory.join("settings.tmp")).unwrap();
    let error = w
        .finish_password_change(
            w.signer_generation,
            &w.active_selection(),
            &target,
            encrypted.clone(),
        )
        .unwrap_err();
    assert!(error.contains("NEW password now applies"));
    assert!(!w.unlocked.contains_key(&target));
    assert_eq!(w.data.as_ref().unwrap().wallet_data, original.wallet_data);
    assert_eq!(
        fs::read(w.directory.join("settings.json")).unwrap(),
        settings
    );
    assert_eq!(fs::read(&path).unwrap(), encrypted);
    assert!(wallet_crypto::unlock(&encrypted, "synthetic-wallet-password").is_err());
    assert!(wallet_crypto::unlock(&encrypted, CHANGED_WALLET_PASSWORD).is_ok());
    let mut reread = Wallet::load(w.directory.clone()).unwrap();
    assert!(reread.check_wallet_file(&target).is_err());
    fs::remove_dir(w.directory.join("settings.tmp")).unwrap();
    let authenticated = reread
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock(CHANGED_WALLET_PASSWORD)
        .unwrap();
    reread
        .finish_wallet_unlock(&target, authenticated, true, None)
        .unwrap();
    assert!(reread.check_wallet_file(&target).is_ok());
    assert_eq!(fs::read(path).unwrap(), encrypted);
    assert_eq!(
        serde_json::to_value(&reread.data.as_ref().unwrap().accounts).unwrap(),
        serde_json::to_value(original.accounts).unwrap()
    );
    fs::remove_dir_all(w.directory).unwrap();
}
#[test]
fn removing_a_profile_preserves_duplicates_in_other_profiles_and_existing_backups() {
    for delete_file in [false, true] {
        let mut w = local_wallet();
        let target = w.profile_id.clone().unwrap();
        let duplicate = w
            .unlock_saved_wallet(&target, "synthetic-wallet-password")
            .unwrap();
        w.save_other_profile("Another copy", duplicate, "synthetic-wallet-password");
        let before = w.data.as_ref().unwrap().clone();
        let other = &before.wallets[1].id;
        let path = storage::managed_wallet_path(&w.directory, &before.wallets[0]).unwrap();
        let ciphertext = fs::read(&path).unwrap();
        let backup = w.directory.join("saved-backup.qubic-wallet");
        fs::write(&backup, &ciphertext).unwrap();
        let unrelated = w.directory.join("unrelated-file");
        fs::write(&unrelated, b"untouched").unwrap();

        w.disconnect();
        let generation = w.signer_generation;
        let hash =
            delete_file.then(|| w.profile_management_hash(&target, "synthetic-wallet-password"));
        w.remove_wallet(generation, &target, hash.as_deref())
            .unwrap();

        let data = w.data.as_ref().unwrap();
        assert_eq!(
            serde_json::to_value(&data.wallets).unwrap(),
            serde_json::to_value(&before.wallets[1..]).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&data.accounts).unwrap(),
            serde_json::to_value(&before.accounts[1..]).unwrap()
        );
        assert_eq!(data.wallet_data.len(), 1);
        assert_eq!(data.wallet_data[other], before.wallet_data[other]);
        assert!(data.active_identity.is_none() && data.active_wallet_id.is_none());
        assert!(!w.status().connected && w.unlocked.is_empty());
        assert!(w.check_signer_generation(generation).is_err());
        assert_eq!(fs::read(&backup).unwrap(), ciphertext);
        assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");

        let mut loaded = Wallet::load(w.directory.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(&loaded.data).unwrap(),
            serde_json::to_value(&w.data).unwrap()
        );
        if delete_file {
            assert!(!path.exists());
        } else {
            let kept = fs::read(&path).unwrap();
            assert_eq!(kept, ciphertext);
            loaded
                .add_wallet(
                    "Restored profile".into(),
                    wallet_crypto::unlock(&kept, "synthetic-wallet-password").unwrap(),
                )
                .unwrap();
            let data = loaded.data.as_ref().unwrap();
            assert_eq!(data.wallets.len(), 2);
            assert_eq!(data.accounts[1].identity, before.accounts[0].identity);
            assert_ne!(data.wallets[1].id, target);
            assert_eq!(fs::read(&path).unwrap(), ciphertext);
        }
        fs::remove_dir_all(w.directory).unwrap();
    }
}

#[test]
fn unregistering_an_unreadable_profile_preserves_its_bytes_and_other_profiles() {
    let mut w = local_wallet();
    let target = w.profile_id.clone().unwrap();
    let duplicate = w
        .unlock_saved_wallet(&target, "synthetic-wallet-password")
        .unwrap();
    w.save_other_profile("Another copy", duplicate, "synthetic-wallet-password");
    let before = w.data.as_ref().unwrap().clone();
    let info = &before.wallets[0];
    let other = &before.wallets[1];
    let path = storage::managed_wallet_path(&w.directory, info).unwrap();
    let other_path = storage::managed_wallet_path(&w.directory, other).unwrap();
    let other_bytes = fs::read(&other_path).unwrap();
    let unreadable = b"an invalid replacement";
    w.disconnect();
    fs::write(&path, unreadable).unwrap();
    assert!(w.begin_profile_management(&target).is_err());
    w.remove_wallet(w.signer_generation, &target, None).unwrap();
    assert_eq!(fs::read(path).unwrap(), unreadable);
    assert_eq!(fs::read(other_path).unwrap(), other_bytes);
    let loaded = Wallet::load(w.directory.clone()).unwrap();
    let settings = loaded.data.as_ref().unwrap();
    assert_eq!(settings.wallets.len(), 1);
    assert_eq!(settings.wallets[0].id, other.id);
    assert_eq!(
        serde_json::to_value(&settings.accounts).unwrap(),
        serde_json::to_value(&before.accounts[1..]).unwrap()
    );
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn connected_profile_cannot_remove_another_record_or_disturb_pending_review() {
    let mut w = local_wallet();
    let active = w.profile_id.clone().unwrap();
    let duplicate = w
        .unlock_saved_wallet(&active, "synthetic-wallet-password")
        .unwrap();
    w.save_other_profile("Inactive profile", duplicate, "synthetic-wallet-password");
    let target = w.data.as_ref().unwrap().wallets[1].clone();
    let selection = w.active_selection();
    let last_used = w.unlocked[&active].last_used;
    pending_review(&mut w, "keep-review");

    let error = w
        .remove_wallet(w.signer_generation, &target.id, None)
        .unwrap_err();
    assert!(error.contains("Sign out"));
    assert_eq!(w.active_selection(), selection);
    assert_eq!(w.unlocked[&active].last_used, last_used);
    assert!(w.approval("keep-review", w.signer_generation).is_ok());
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn removing_last_profile_keeps_empty_settings_authoritative() {
    let mut w = local_wallet();
    let target = w.profile_id.clone().unwrap();
    w.add_seed(
        target.clone(),
        keys::random_seed().unwrap(),
        "Second account".into(),
    )
    .unwrap();
    assert_eq!(w.status().accounts.len(), 2);

    w.disconnect();
    let hash = w.profile_management_hash(&target, "synthetic-wallet-password");
    w.remove_wallet(w.signer_generation, &target, Some(&hash))
        .unwrap();
    let data = w.data.as_ref().unwrap();
    assert!(data.wallets.is_empty() && data.accounts.is_empty() && data.wallet_data.is_empty());
    assert_eq!(w.active_selection(), (None, None));
    assert!(w.unlocked.is_empty());
    assert!(!w.status().configured && !w.status().connected && !w.status().signer_unlocked);
    let mut loaded = Wallet::load(w.directory.clone()).unwrap();
    assert!(!loaded.status().configured && !loaded.status().connected);
    loaded
        .add_wallet(
            "New profile".into(),
            wallet_crypto::new(
                "new-password",
                keys::random_seed().unwrap(),
                "New account".into(),
            )
            .unwrap(),
        )
        .unwrap();
    assert!(
        loaded.status().active_wallet_id.is_some() && loaded.status().active_identity.is_some()
    );
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn failed_profile_removal_preserves_settings_and_the_encrypted_file() {
    let mut w = local_wallet();
    let target = w.profile_id.clone().unwrap();
    w.disconnect();
    let hash = w.profile_management_hash(&target, "synthetic-wallet-password");
    let before = serde_json::to_value(&w.data).unwrap();
    let stored = fs::read(w.directory.join("settings.json")).unwrap();
    let ciphertext = w.read_wallet_file(&target).unwrap();
    let generation = w.signer_generation;
    fs::create_dir(w.directory.join("settings.tmp")).unwrap();

    assert!(w.remove_wallet(generation, &target, Some(&hash)).is_err());

    assert_eq!(serde_json::to_value(&w.data).unwrap(), before);
    assert_eq!(fs::read(w.directory.join("settings.json")).unwrap(), stored);
    assert_eq!(w.read_wallet_file(&target).unwrap(), ciphertext);
    assert_eq!(w.signer_generation, generation);
    assert!(!w.status().connected);
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn native_removal_requires_the_original_generation_and_deletion_requires_the_authenticated_hash() {
    let mut w = local_wallet();
    let target = w.profile_id.clone().unwrap();
    let path = storage::managed_wallet_path(&w.directory, w.wallet_info(&target).unwrap()).unwrap();
    let original = fs::read(&path).unwrap();
    w.disconnect();
    let generation = w.signer_generation;
    let hash = w.profile_management_hash(&target, "synthetic-wallet-password");
    assert!(w
        .check_profile_removal(generation, "unknown", None)
        .is_err());
    assert!(w
        .check_profile_removal(generation, &target, Some(&hash))
        .is_ok());
    fs::write(&path, b"a replacement after password authentication").unwrap();
    assert!(w.remove_wallet(generation, &target, Some(&hash)).is_err());
    fs::write(&path, &original).unwrap();
    w.lock_all("Native confirmation cancelled by OS lock");
    assert!(w.remove_wallet(generation, &target, Some(&hash)).is_err());
    assert!(w.remove_wallet(generation, &target, None).is_err());
    fs::remove_file(&path).unwrap();
    assert!(w.begin_profile_management(&target).is_err());
    assert!(w
        .remove_wallet(w.signer_generation, &target, Some(&hash))
        .is_err());
    w.remove_wallet(w.signer_generation, &target, None).unwrap();
    assert!(!w.status().configured);
    assert!(!path.exists());
    fs::remove_dir_all(w.directory).unwrap();
}
#[test]
fn corrupt_wallet_is_unavailable_and_never_reset() {
    let directory =
        std::env::temp_dir().join(format!("qubicswap-corrupt-data-test-{}", id().unwrap()));
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("settings.json");
    fs::write(&path, b"{broken").unwrap();
    let state = WalletState::initialize(directory.clone());
    assert!(matches!(state, WalletState::Unavailable(_)));
    assert_eq!(state.wallet().err().unwrap(), "Invalid wallet settings");
    assert_eq!(fs::read(&path).unwrap(), b"{broken");
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn account_file_survives_settings_failure_and_authenticated_unlock_repairs_cache() {
    let mut w = local_wallet();
    let original = w.data.clone().unwrap();
    let wallet_id = original.wallets[0].id.clone();
    let path = storage::managed_wallet_path(&w.directory, &original.wallets[0]).unwrap();
    let settings = fs::read(w.directory.join("settings.json")).unwrap();
    let seed = [b'c'; 55];
    let identity = keys::identity(&keys::public_key(&seed).unwrap());
    fs::create_dir(w.directory.join("settings.tmp")).unwrap();
    let error = w
        .add_seed(
            wallet_id.clone(),
            ProtectedBytes::from_slice(&seed).unwrap(),
            "Account 2".into(),
        )
        .unwrap_err();
    assert!(error.contains("Account saved in the encrypted wallet file"));
    assert_eq!(w.data.as_ref().unwrap().accounts.len(), 1);
    assert_eq!(w.data.as_ref().unwrap().wallet_data, original.wallet_data);
    assert!(!w.unlocked.contains_key(&wallet_id));
    assert_eq!(
        fs::read(w.directory.join("settings.json")).unwrap(),
        settings
    );
    let ciphertext = fs::read(&path).unwrap();
    let authenticated = wallet_crypto::unlock(&ciphertext, "synthetic-wallet-password").unwrap();
    assert_eq!(authenticated.accounts().len(), 2);
    assert!(authenticated
        .accounts()
        .iter()
        .any(|account| account.identity == identity));
    drop(authenticated);
    let reread = Wallet::load(w.directory.clone()).unwrap();
    assert!(!reread
        .data
        .as_ref()
        .unwrap()
        .wallet_data
        .contains_key(&wallet_id));
    assert!(reread.status().wallets[0].file_error.is_some());
    fs::remove_dir(w.directory.join("settings.tmp")).unwrap();
    let authenticated = w
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    w.finish_wallet_unlock(&wallet_id, authenticated, false, None)
        .unwrap();
    assert_eq!(w.data.as_ref().unwrap().accounts.len(), 2);
    assert_eq!(w.unlocked[&wallet_id].wallet.accounts().len(), 2);
    assert_eq!(fs::read(path).unwrap(), ciphertext);
    let reread = Wallet::load(w.directory.clone()).unwrap();
    assert_eq!(reread.data.as_ref().unwrap().accounts.len(), 2);
    assert!(reread.check_wallet_file(&wallet_id).is_ok());
    fs::remove_dir_all(w.directory).unwrap();
}
#[test]
fn locking_signing_keeps_the_profile_and_its_encrypted_file() {
    let mut w = local_wallet();
    let target = w.data.as_ref().unwrap().wallets[0].id.clone();
    w.save_other_profile(
        "Other wallet",
        wallet_crypto::new(
            "other-wallet-password",
            keys::random_seed().unwrap(),
            "Other account".into(),
        )
        .unwrap(),
        "synthetic-wallet-password",
    );
    let identity = w.data.as_ref().unwrap().accounts[0].identity.clone();
    w.select_account(&target, &identity).unwrap();
    let wallet_before = serde_json::to_value(w.data.as_ref().unwrap()).unwrap();
    let stored_before = fs::read(w.directory.join("settings.json")).unwrap();
    let identity_before = w.status().active_identity;
    let (sender, receiver) = oneshot::channel();
    let mut unsigned = vec![0; 80];
    unsigned[64] = 1;
    let mut summary = transaction::decode(&unsigned, id().unwrap()).unwrap();
    summary.source = identity_before.clone().unwrap();
    w.pending = Some(Pending {
        bytes: unsigned,
        summary,
        escrow: None,
        tick_offset: None,
        active: w.active_selection(),
        phase: PendingPhase::Review,
        response: sender,
        _prompt_authority: watch::channel(()).0,
    });

    assert!(w.status().signer_unlocked);
    w.lock_wallet(None).unwrap();

    assert!(w.status().connected);
    assert!(!w.status().signer_unlocked);
    assert!(w.status().unlocked_wallet_ids.is_empty());
    assert_eq!(w.status().active_identity, identity_before);
    assert!(!w.unlocked.contains_key(&target));
    assert!(w.pending.is_none());
    assert_eq!(
        receiver.blocking_recv().unwrap(),
        Err("Wallet locked".into())
    );
    assert_eq!(
        serde_json::to_value(w.data.as_ref().unwrap()).unwrap(),
        wallet_before
    );
    assert_eq!(
        fs::read(w.directory.join("settings.json")).unwrap(),
        stored_before
    );
    let reread = Wallet::load(w.directory.clone()).unwrap();
    let data = STANDARD
        .decode(&reread.data.as_ref().unwrap().wallet_data[&target])
        .unwrap();
    let restored = wallet_crypto::unlock(&data, "synthetic-wallet-password").unwrap();
    assert_eq!(
        Some(restored.accounts()[0].identity.clone()),
        identity_before
    );
    w.unlocked
        .insert(target, SigningWallet::new(restored, w.signing_timeout));
    assert!(w.status().signer_unlocked);
    fs::remove_dir_all(w.directory).unwrap();
}
#[test]
fn adding_a_profile_selects_its_first_account_and_sign_out_reveals_the_saved_profiles() {
    let mut wallet = local_wallet();
    let first = wallet.profile_id.clone().unwrap();
    wallet.disconnect();
    let generation = wallet.signer_generation;
    wallet
        .add_wallet(
            "Savings".into(),
            wallet_crypto::new(
                "synthetic-savings-password",
                keys::random_seed().unwrap(),
                "Savings account".into(),
            )
            .unwrap(),
        )
        .unwrap();
    assert!(wallet.check_signer_generation(generation).is_err());
    let savings = &wallet.data.as_ref().unwrap().accounts[1];
    let target = savings.wallet_id.clone();
    assert_eq!(
        wallet.active_selection(),
        (Some(target.clone()), Some(savings.identity.clone()))
    );
    assert!(wallet.status().signer_unlocked);
    assert_eq!(wallet.status().wallets.len(), 1);
    assert_eq!(wallet.status().accounts.len(), 1);

    wallet.disconnect();
    assert!(wallet.connect_for_test(&first, "wrong password").is_err());
    assert!(!wallet.status().connected);
    assert_eq!(
        wallet.active_selection().0.as_deref(),
        Some(target.as_str())
    );
    wallet
        .connect_for_test(&first, "synthetic-wallet-password")
        .unwrap();
    assert_eq!(wallet.status().active_wallet_id, Some(first));
    assert!(wallet.status().signer_unlocked);
    let reopened = Wallet::load(wallet.directory.clone()).unwrap();
    let screen = serde_json::to_value(reopened.screen()).unwrap();
    assert!(screen["status"]["activeWalletId"].is_null());
    assert_eq!(screen["status"]["wallets"][1]["id"], target);
    assert_eq!(screen["status"]["accounts"][1]["walletId"], target);
    assert_eq!(screen["status"]["unlockedWalletIds"], serde_json::json!([]));
    assert!(screen["status"]["activeIdentity"].is_null());
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn adding_or_connecting_a_profile_requires_signing_out_before_any_changes() {
    let mut wallet = local_wallet();
    let target = wallet.profile_id.clone().unwrap();
    let imported = wallet
        .unlock_saved_wallet(&target, "synthetic-wallet-password")
        .unwrap();
    let settings = fs::read(wallet.directory.join("settings.json")).unwrap();
    let generation = wallet.signer_generation;
    pending_review(&mut wallet, "existing-profile");

    assert_eq!(
        wallet
            .add_wallet("Another profile".into(), imported)
            .unwrap_err(),
        "Sign out of the current wallet first"
    );
    assert!(wallet
        .connect_for_test(&target, "synthetic-wallet-password")
        .is_err());
    assert_eq!(wallet.signer_generation, generation);
    assert_eq!(wallet.profile_id, Some(target));
    assert_eq!(wallet.unlocked.len(), 1);
    assert!(wallet.approval("existing-profile", generation).is_ok());
    assert_eq!(
        fs::read(wallet.directory.join("settings.json")).unwrap(),
        settings
    );
    assert_eq!(
        fs::read_dir(wallet.directory.join("wallets"))
            .unwrap()
            .count(),
        1
    );
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn password_connect_installs_signer_and_disconnect_cancels_signing() {
    let mut w = local_wallet();
    let directory = w.directory.clone();
    let mut reread = Wallet::load(directory.clone()).unwrap();
    assert!(!reread.status().connected);
    assert!(!reread.status().signer_unlocked);
    assert!(reread.status().unlocked_wallet_ids.is_empty());
    let wallet_id = reread.data.as_ref().unwrap().wallets[0].id.clone();
    assert!(reread
        .connect_for_test(&wallet_id, "wrong password")
        .is_err());
    assert!(!reread.status().connected);
    reread
        .connect_for_test(&wallet_id, "synthetic-wallet-password")
        .unwrap();
    assert!(reread.status().signer_unlocked);
    let (sender, receiver) = oneshot::channel();
    let unsigned = vec![0; 80];
    let mut summary = transaction::decode(
        &{
            let mut bytes = unsigned.clone();
            bytes[64] = 1;
            bytes
        },
        id().unwrap(),
    )
    .unwrap();
    summary.source = w.data.as_ref().unwrap().active_identity.clone().unwrap();
    w.pending = Some(Pending {
        bytes: unsigned,
        summary,
        escrow: None,
        tick_offset: None,
        active: w.active_selection(),
        phase: PendingPhase::Review,
        response: sender,
        _prompt_authority: watch::channel(()).0,
    });
    w.disconnect();
    assert!(w.unlocked.is_empty());
    assert!(!w.status().connected);
    assert!(receiver.blocking_recv().unwrap().is_err());
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn signing_timeouts_expire_at_the_selected_boundary() {
    let mut w = local_wallet();
    let wallet_id = w.data.as_ref().unwrap().wallets[0].id.clone();
    assert_eq!(w.status().signing_timeout, SigningTimeout::TwoMinutes);
    for (option, seconds) in [
        ("twoMinutes", 120),
        ("fiveMinutes", 300),
        ("thirtyMinutes", 1800),
        ("twentyFourHours", 24 * 3600),
    ] {
        let timeout: SigningTimeout = serde_json::from_value(option.into()).unwrap();
        let authenticated = w
            .begin_wallet_unlock(&wallet_id)
            .unwrap()
            .unlock("synthetic-wallet-password")
            .unwrap();
        w.finish_wallet_unlock(
            &wallet_id,
            authenticated,
            false,
            Some(UnlockTimeout::Profile(timeout)),
        )
        .unwrap();
        let status = serde_json::to_value(w.status()).unwrap();
        assert_eq!(status["signingTimeout"], option);
        assert!(w.status().signer_unlocked);
        let deadline = w.unlocked[&wallet_id].last_used + Duration::from_secs(seconds);
        assert!(
            !w.expire_signers(deadline - Duration::from_nanos(1)),
            "{option}"
        );
        assert!(w.expire_signers(deadline), "{option}");
        assert!(w.status().connected);
        assert!(w.unlocked.is_empty());
        assert_eq!(w.status().signing_timeout, timeout);
    }
    assert!(serde_json::from_value::<SigningTimeout>("oneWeek".into()).is_err());
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn each_transaction_signer_is_consumed_only_after_successful_signing() {
    let mut w = local_wallet();
    let wallet_id = w.profile_id.clone().unwrap();
    w.disconnect();
    let password = "synthetic-wallet-password";
    let policy = serde_json::from_value("eachTransaction".into()).unwrap();
    let authenticated = w
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock(password)
        .unwrap();
    w.finish_wallet_unlock(
        &wallet_id,
        authenticated,
        true,
        Some(UnlockTimeout::Profile(policy)),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(w.status()).unwrap()["signingTimeout"],
        "eachTransaction"
    );
    let last_used = w.unlocked[&wallet_id].last_used;
    assert!(!w.expire_signers(last_used + Duration::from_secs(7 * 24 * 3600)));

    let generation = w.signer_generation;
    pending_draft(&mut w, "first");
    assert_eq!(
        w.sign_approved("first", generation, 100).unwrap_err(),
        "Confirm the transaction before signing"
    );
    let pending = w.pending.as_mut().unwrap();
    pending.phase = PendingPhase::Approved(generation);
    let mut expected_bytes = pending.bytes.clone();
    expected_bytes[72..76].copy_from_slice(&134u32.to_le_bytes());
    assert_eq!(
        w.sign_approved("first", generation, u32::MAX).unwrap_err(),
        "Transaction target tick overflow"
    );
    assert_eq!(w.unlocked[&wallet_id].last_used, last_used);

    let signed = w.sign_approved("first", generation, 100).unwrap();
    assert_eq!(&signed[..expected_bytes.len()], expected_bytes);
    assert_eq!(signed.len(), expected_bytes.len() + 64);
    assert_eq!(w.signer_generation, generation);
    let status = w.status();
    assert!(status.connected);
    assert_eq!(status.active_wallet_id.as_deref(), Some(wallet_id.as_str()));
    assert!(!status.signer_unlocked);
    assert!(status.unlocked_wallet_ids.is_empty());
    let completed = w.pending.take().unwrap();
    assert_eq!(completed.summary.id, "first");
    assert_eq!(completed.phase, PendingPhase::Approved(generation));

    pending_review(&mut w, "second");
    w.pending.as_mut().unwrap().phase = PendingPhase::Approved(generation);
    assert_eq!(
        w.sign_approved("second", generation, 99).unwrap_err(),
        "Unlock this wallet before approving"
    );
    let active = w.active_selection();
    let authenticated = w
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock(password)
        .unwrap();
    w.finish_wallet_unlock(&wallet_id, authenticated, false, None)
        .unwrap();
    w.finish_request_unlock("second", generation, &active)
        .unwrap();
    assert!(w.sign_approved("second", generation + 1, 99).is_ok());
    assert!(!w.signer_is_live());
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn no_inactivity_lock_still_requires_fresh_authentication_after_manual_or_os_lock() {
    let mut w = local_wallet();
    let wallet_id = w.profile_id.clone().unwrap();
    w.disconnect();
    let authenticated = w.begin_wallet_unlock(&wallet_id).unwrap();
    assert!(authenticated.unlock("wrong-password").is_err());
    assert_eq!(w.status().signing_timeout, SigningTimeout::TwoMinutes);
    let authenticated = w
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    let no_lock = SigningTimeout::NoInactivityLock;
    w.finish_wallet_unlock(
        &wallet_id,
        authenticated,
        true,
        Some(UnlockTimeout::Profile(no_lock)),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(w.status()).unwrap()["signingTimeout"],
        "noInactivityLock"
    );
    let after_week = w.unlocked[&wallet_id].last_used + Duration::from_secs(7 * 24 * 3600);
    assert!(!w.expire_signers(after_week));
    assert!(w.status().signer_unlocked);

    w.lock_wallet(None).unwrap();
    assert!(w.status().connected);
    assert!(w.unlocked.is_empty());
    assert_eq!(w.status().signing_timeout, no_lock);

    let unlock = w.begin_wallet_unlock(&wallet_id).unwrap();
    let generation = w.signer_generation;
    let active = w.active_selection();
    let authenticated = unlock.unlock("synthetic-wallet-password").unwrap();
    w.check_settings_unlock(generation, &active).unwrap();
    w.finish_wallet_unlock(&wallet_id, authenticated, false, None)
        .unwrap();
    assert!(w.status().signer_unlocked);
    assert!(!w.expire_signers(after_week));

    let unlock = w.begin_wallet_unlock(&wallet_id).unwrap();
    let generation = w.signer_generation;
    w.apply_os_lock(LockEvent::FullLock);
    assert!(unlock.unlock("synthetic-wallet-password").is_ok());
    assert!(w.check_settings_unlock(generation, &active).is_err());
    assert!(w.status().connected);
    assert!(w.unlocked.is_empty());
    assert_eq!(w.status().signing_timeout, no_lock);
    assert_eq!(
        Wallet::load(w.directory.clone())
            .unwrap()
            .status()
            .signing_timeout,
        SigningTimeout::TwoMinutes
    );
    w.disconnect();
    w.connect_for_test(&wallet_id, "synthetic-wallet-password")
        .unwrap();
    assert_eq!(w.status().signing_timeout, SigningTimeout::TwoMinutes);
    fs::remove_dir_all(w.directory).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn mac_screen_lock_keeps_only_until_sign_out_signing_and_cancels_approval() {
    let mut w = local_wallet();
    let wallet_id = w.profile_id.clone().unwrap();
    let no_lock = SigningTimeout::NoInactivityLock;
    for timeout in [
        SigningTimeout::TwoMinutes,
        SigningTimeout::EachTransaction,
        no_lock,
    ] {
        let authenticated = w
            .begin_wallet_unlock(&wallet_id)
            .unwrap()
            .unlock("synthetic-wallet-password")
            .unwrap();
        w.finish_wallet_unlock(
            &wallet_id,
            authenticated,
            false,
            Some(UnlockTimeout::Profile(timeout)),
        )
        .unwrap();
        let generation = w.signer_generation;
        let active = w.active_selection();
        let last_used = w.unlocked[&wallet_id].last_used;
        pending_draft(&mut w, "approved");
        let (response, receiver) = oneshot::channel();
        let pending = w.pending.as_mut().unwrap();
        pending.phase = PendingPhase::Approved(generation);
        pending.response = response;
        assert!(w.approval("approved", generation).is_ok());

        w.apply_os_lock(LockEvent::MacScreenLocked);

        assert_eq!(
            receiver.blocking_recv().unwrap(),
            Err("Screen locked".into())
        );
        assert!(w.check_settings_unlock(generation, &active).is_err());
        assert_eq!(
            w.sign_approved("approved", generation, 100).unwrap_err(),
            "Signing request was cancelled"
        );
        assert!(w.status().connected);
        assert_eq!(w.status().signing_timeout, timeout);
        assert_eq!(w.signer_is_live(), timeout == no_lock);
        if timeout == no_lock {
            assert_eq!(w.unlocked[&wallet_id].last_used, last_used);
        } else {
            assert!(w.unlocked.is_empty());
        }
    }

    pending_draft(&mut w, "new-draft");
    assert_eq!(
        w.sign_approved("new-draft", w.signer_generation, 100)
            .unwrap_err(),
        "Confirm the transaction before signing"
    );
    w.apply_os_lock(LockEvent::FullLock);
    assert!(w.unlocked.is_empty());
    assert!(w.status().connected);
    assert_eq!(w.status().signing_timeout, no_lock);
    fs::remove_dir_all(w.directory).unwrap();
}

#[test]
fn pending_transaction_unlock_requires_native_choice_to_change_the_signing_timeout() {
    let mut w = local_wallet();
    let wallet_id = w.profile_id.clone().unwrap();
    w.lock_wallet(None).unwrap();
    pending_review(&mut w, "transaction-unlock");
    let generation = w.signer_generation;
    w.pending.as_mut().unwrap().phase = PendingPhase::UnlockForReview(generation);
    let active = w.active_selection();
    let unlock = w.begin_wallet_unlock(&wallet_id).unwrap();
    let authenticated = unlock.unlock("synthetic-wallet-password").unwrap();
    w.check_request_unlock(
        "transaction-unlock",
        generation,
        PendingPhase::UnlockForReview(generation),
    )
    .unwrap();
    assert!(w
        .finish_wallet_unlock(
            &wallet_id,
            authenticated,
            false,
            Some(UnlockTimeout::Profile(SigningTimeout::FiveMinutes))
        )
        .unwrap_err()
        .contains("Change the signing timeout in Settings"));
    assert!(w.unlocked.is_empty());
    assert_eq!(w.status().signing_timeout, SigningTimeout::TwoMinutes);
    assert_eq!(w.signer_generation, generation);
    let authenticated = w
        .begin_wallet_unlock(&wallet_id)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    w.check_request_unlock(
        "transaction-unlock",
        generation,
        PendingPhase::UnlockForReview(generation),
    )
    .unwrap();
    w.finish_wallet_unlock(
        &wallet_id,
        authenticated,
        false,
        Some(UnlockTimeout::NativeTransaction(
            SigningTimeout::FiveMinutes,
        )),
    )
    .unwrap();
    assert_eq!(w.signer_generation, generation + 1);
    assert_eq!(
        w.finish_request_unlock("transaction-unlock", generation, &active)
            .unwrap(),
        PendingPhase::Review
    );
    assert_eq!(w.signer_generation, generation + 1);
    assert_eq!(
        w.sign_approved("transaction-unlock", generation + 1, 99)
            .unwrap_err(),
        "Confirm the transaction before signing"
    );
    assert_eq!(w.status().signing_timeout, SigningTimeout::FiveMinutes);
    let signer = &w.unlocked[&wallet_id];
    assert!(signer.is_live(signer.last_used + Duration::from_secs(299)));
    assert!(!signer.is_live(signer.last_used + Duration::from_secs(300)));
    fs::remove_dir_all(w.directory).unwrap();
}
#[test]
fn browsing_does_not_extend_signer_activity_and_successful_account_save_does() {
    let mut w = local_wallet();
    let wallet_id = w.data.as_ref().unwrap().wallets[0].id.clone();
    let before = w.unlocked[&wallet_id].last_used;
    let _ = w.status();
    let _ = w.screen();
    assert_eq!(w.unlocked[&wallet_id].last_used, before);
    w.add_seed(
        wallet_id.clone(),
        keys::random_seed().unwrap(),
        "New account".into(),
    )
    .unwrap();
    assert!(w.unlocked[&wallet_id].last_used > before);
    fs::remove_dir_all(w.directory).unwrap();
}
#[test]
fn weak_passwords_need_separate_consent_for_creation_and_change() {
    let create =
        |password, consent| create_profile(password, keys::random_seed().unwrap(), consent);
    assert!(create("", Some(true)).is_err());
    assert!(create("test1234", None).is_err());
    assert!(create("test1234", Some(false)).is_err());
    let mut profile = create("test1234", Some(true)).unwrap();

    let mut change = |password, consent| encrypt_with_new_password(&mut profile, password, consent);
    assert!(change("", Some(true)).is_err());
    assert!(change("weak", None).is_err());
    assert!(change("weak", Some(false)).is_err());
    let encrypted = change("weak", Some(true)).unwrap();
    assert!(wallet_crypto::unlock(&encrypted, "weak").is_ok());
}
#[test]
fn new_password_policy_and_feedback_agree_on_the_strength_threshold() {
    let password = "TestMeNow!";
    assert_eq!(
        ensure_new_password(password, None).unwrap_err(),
        NEW_PASSWORD_ERROR
    );
    assert_eq!(
        serde_json::to_value(PasswordStrength::estimate(password)).unwrap(),
        serde_json::json!({ "score": 3, "strong": false, "feedback": NEW_PASSWORD_ERROR })
    );
    assert_eq!(
        serde_json::to_value(PasswordStrength::estimate("bcdefghijk")).unwrap()["feedback"],
        "Sequences like 123 are easy to guess."
    );
    assert!(ensure_new_password("F6!z9Kn#L0Pq8&W2t4M", None).is_ok());
}
#[test]
fn locks_invalidate_in_flight_secret_operations() {
    let mut w = local_wallet();
    let before_os = w.signer_generation;
    w.lock_all("OS locked");
    assert!(w.check_signer_generation(before_os).is_err());
    assert!(w.status().connected);
    let after_os = w.signer_generation;
    w.lock_wallet(None).unwrap();
    assert!(w.check_signer_generation(after_os).is_err());
    let after_manual = w.signer_generation;
    w.disconnect();
    assert!(w.check_signer_generation(after_manual).is_err());
    fs::remove_dir_all(w.directory).unwrap();
}
#[test]
fn duplicate_identity_cannot_cross_profiles_for_signing_selection_or_management() {
    let mut wallet = local_wallet();
    let first = wallet.profile_id.clone().unwrap();
    let identity = wallet.active_selection().1.unwrap();
    let duplicate = wallet
        .unlock_saved_wallet(&first, "synthetic-wallet-password")
        .unwrap();
    wallet.save_other_profile("Duplicate", duplicate, "synthetic-wallet-password");
    let other = wallet.data.as_ref().unwrap().wallets[1].clone();
    let generation = wallet.signer_generation;
    let active = wallet.active_selection();
    pending_review(&mut wallet, "original-profile-review");
    assert!(wallet
        .approval("original-profile-review", generation)
        .is_ok());

    assert!(wallet.select_account(&other.id, &identity).is_err());
    assert!(wallet.lock_wallet(Some(other.id.clone())).is_err());
    assert!(wallet.begin_wallet_unlock(&other.id).is_err());
    assert!(wallet
        .add_seed(
            other.id.clone(),
            keys::random_seed().unwrap(),
            "Foreign account".into()
        )
        .is_err());
    assert!(wallet
        .rename_account(&other.id, &identity, "Foreign alias".into())
        .is_err());
    assert!(wallet
        .check_wallet_edit(generation, &active, &other.id)
        .is_err());
    assert!(wallet
        .save_backup_copy(
            generation,
            &other.id,
            &other.file_hash,
            &wallet.directory.join("external-backup.qubic-wallet")
        )
        .is_err());
    assert_eq!(wallet.active_selection(), active);
    assert_eq!(wallet.status().unlocked_wallet_ids, vec![first]);
    assert!(wallet
        .approval("original-profile-review", generation)
        .is_ok());

    wallet.disconnect();
    wallet
        .connect_for_test(&other.id, "synthetic-wallet-password")
        .unwrap();
    assert!(wallet.check_seed_context(generation, &active).is_err());
    assert!(wallet
        .approval("original-profile-review", generation)
        .is_err());
    assert_eq!(wallet.status().active_wallet_id, Some(other.id.clone()));
    assert_eq!(wallet.status().active_identity, Some(identity.clone()));
    assert_eq!(wallet.status().unlocked_wallet_ids, vec![other.id]);
    assert_eq!(wallet.status().accounts.len(), 1);
    fs::remove_dir_all(wallet.directory).unwrap();
}
#[test]
fn first_wallet_settings_failure_keeps_a_complete_wallet_and_reports_its_recovery_path() {
    let directory =
        std::env::temp_dir().join(format!("qubicswap-first-wallet-test-{}", id().unwrap()));
    let mut wallet = Wallet::load(directory.clone()).unwrap();
    let unlocked = wallet_crypto::new(
        "synthetic-wallet-password",
        keys::random_seed().unwrap(),
        "Account 1".into(),
    )
    .unwrap();
    let ciphertext = unlocked.encode();
    let identity = unlocked.accounts()[0].identity.clone();
    fs::create_dir(directory.join("settings.tmp")).unwrap();
    let error = wallet
        .add_wallet("First wallet".into(), unlocked)
        .unwrap_err();
    assert!(wallet.data.is_none() && !wallet.status().connected && wallet.unlocked.is_empty());
    assert!(!directory.join("settings.json").exists());
    let files = fs::read_dir(directory.join("wallets"))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(files.len(), 1);
    let path = files[0].path();
    assert!(error.contains(path.to_str().unwrap()) && error.contains("import this file"));
    assert_eq!(fs::read(&path).unwrap(), ciphertext);
    let recovered =
        wallet_crypto::unlock(&fs::read(path).unwrap(), "synthetic-wallet-password").unwrap();
    assert_eq!(recovered.accounts()[0].identity, identity);
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn password_worker_leaves_wallet_available_for_lock_and_rejects_stale_completion() {
    use std::sync::{mpsc, Arc};
    let wallet = Arc::new(Mutex::new(local_wallet()));
    let (saved, generation, directory) = {
        let w = wallet.lock().unwrap();
        let id = &w.data.as_ref().unwrap().wallets[0].id;
        (
            w.saved_wallet_file(id).unwrap(),
            w.signer_generation,
            w.directory.clone(),
        )
    };
    let (started, ready) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let work = std::thread::spawn(move || {
        tauri::async_runtime::block_on(password_work(move || {
            started.send(()).unwrap();
            wait.recv().unwrap();
            saved.unlock("synthetic-wallet-password")
        }))
    });
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    {
        let mut w = wallet
            .try_lock()
            .expect("password work must release the wallet mutex");
        w.lock_all("Synthetic OS lock while worker runs");
        assert!(w.unlocked.is_empty());
        assert!(w.status().connected);
    }
    release.send(()).unwrap();
    let unlocked = work.join().unwrap().unwrap();
    let w = wallet.lock().unwrap();
    assert!(w.check_signer_generation(generation).is_err());
    assert!(w.unlocked.is_empty());
    drop(unlocked);
    drop(w);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn changed_running_file_blocks_secret_operations_until_authenticated_target_refresh() {
    let mut wallet = local_wallet();
    let target = wallet.data.as_ref().unwrap().wallets[0].id.clone();
    wallet.save_other_profile(
        "Other wallet",
        wallet_crypto::new(
            "other-wallet-password",
            keys::random_seed().unwrap(),
            "Other account".into(),
        )
        .unwrap(),
        "synthetic-wallet-password",
    );
    let identity = wallet.data.as_ref().unwrap().accounts[0].identity.clone();
    wallet.select_account(&target, &identity).unwrap();
    let original = wallet.data.as_ref().unwrap().clone();
    let other = original.wallets[1].id.clone();
    let other_accounts: Vec<_> = original
        .accounts
        .iter()
        .filter(|account| account.wallet_id == other)
        .cloned()
        .collect();
    let other_path = storage::managed_wallet_path(&wallet.directory, &original.wallets[1]).unwrap();
    let other_bytes = fs::read(&other_path).unwrap();
    let target_path =
        storage::managed_wallet_path(&wallet.directory, &original.wallets[0]).unwrap();
    let replacement = wallet_crypto::new(
        "replacement-password",
        ProtectedBytes::from_slice(&[b'x'; 55]).unwrap(),
        "External account".into(),
    )
    .unwrap();
    let replacement_identity = replacement.accounts()[0].identity.clone();
    let ciphertext = replacement.encode();
    drop(replacement);
    let settings = fs::read(wallet.directory.join("settings.json")).unwrap();
    pending_review(&mut wallet, "external-change");
    let generation = wallet.signer_generation;
    let summary = wallet.pending.as_ref().unwrap().summary.clone();
    fs::write(&target_path, &ciphertext).unwrap();
    assert!(wallet
        .approval("external-change", generation)
        .err()
        .unwrap()
        .contains("changed"));
    wallet.cancel("Synthetic request closed");
    assert!(wallet
        .check_sign_request(&summary)
        .unwrap_err()
        .contains("changed"));
    assert!(wallet
        .add_seed(
            target.clone(),
            keys::random_seed().unwrap(),
            "Stale account".into()
        )
        .unwrap_err()
        .contains("changed"));
    // Backup copies and retained-key operations refuse changed working files.
    assert!(wallet
        .check_wallet_file(&target)
        .unwrap_err()
        .contains("changed"));
    assert!(wallet.saved_wallet_file(&target).is_err());
    assert!(wallet
        .begin_profile_management(&target)
        .err()
        .unwrap()
        .contains("Sign out"));
    assert_eq!(fs::read(&target_path).unwrap(), ciphertext);
    assert!(!wallet.status().signer_unlocked);
    assert!(wallet.status().unlocked_wallet_ids.is_empty());
    assert!(wallet
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock("wrong password")
        .is_err());
    assert_eq!(
        serde_json::to_value(&wallet.data).unwrap(),
        serde_json::to_value(&Some(original.clone())).unwrap()
    );
    assert_eq!(
        fs::read(wallet.directory.join("settings.json")).unwrap(),
        settings
    );
    assert!(!wallet.unlocked.contains_key(&target));
    let authenticated = wallet
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock("replacement-password")
        .unwrap();
    wallet
        .finish_wallet_unlock(&target, authenticated, false, None)
        .unwrap();
    let data = wallet.data.as_ref().unwrap();
    assert_eq!(
        data.accounts
            .iter()
            .filter(|account| account.wallet_id == target)
            .count(),
        1
    );
    assert_eq!(
        serde_json::to_value(
            data.accounts
                .iter()
                .filter(|account| account.wallet_id == other)
                .collect::<Vec<_>>()
        )
        .unwrap(),
        serde_json::to_value(&other_accounts).unwrap()
    );
    assert_eq!(data.wallets[0].id, original.wallets[0].id);
    assert_eq!(data.wallets[0].name, original.wallets[0].name);
    assert_eq!(
        data.wallets[0].file_hash,
        storage::ciphertext_hash(&ciphertext)
    );
    assert_eq!(
        wallet.active_selection(),
        (Some(target.clone()), Some(replacement_identity))
    );
    assert!(wallet.status().signer_unlocked);
    assert_eq!(fs::read(target_path).unwrap(), ciphertext);
    assert_eq!(fs::read(other_path).unwrap(), other_bytes);
    let reread = Wallet::load(wallet.directory.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(reread.data).unwrap(),
        serde_json::to_value(&wallet.data).unwrap()
    );
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn changed_closed_file_refreshes_accounts_only_after_password_connect() {
    let wallet = local_wallet();
    let directory = wallet.directory.clone();
    let original = wallet.data.as_ref().unwrap().clone();
    let target = original.wallets[0].id.clone();
    let path = storage::managed_wallet_path(&directory, &original.wallets[0]).unwrap();
    let mut external = wallet
        .unlock_saved_wallet(&target, "synthetic-wallet-password")
        .unwrap();
    let (ciphertext, added) = external
        .prepare_account(
            ProtectedBytes::from_slice(&[b'y'; 55]).unwrap(),
            "Externally added".into(),
        )
        .unwrap();
    drop(external);
    drop(wallet);
    fs::write(&path, &ciphertext).unwrap();
    let settings = fs::read(directory.join("settings.json")).unwrap();
    let mut wallet = Wallet::load(directory.clone()).unwrap();
    assert!(wallet.status().configured && !wallet.status().connected);
    assert!(!wallet
        .data
        .as_ref()
        .unwrap()
        .wallet_data
        .contains_key(&target));
    assert!(wallet.unlocked.is_empty());
    assert!(!wallet.status().signer_unlocked);
    assert!(wallet.status().wallets[0].file_error.is_some());
    assert!(wallet
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock("wrong password")
        .is_err());
    assert_eq!(wallet.data.as_ref().unwrap().accounts.len(), 1);
    assert_eq!(fs::read(directory.join("settings.json")).unwrap(), settings);
    let authenticated = wallet
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    wallet
        .finish_wallet_unlock(&target, authenticated, true, None)
        .unwrap();
    let data = wallet.data.as_ref().unwrap();
    assert_eq!(data.accounts.len(), 2);
    assert!(data
        .accounts
        .iter()
        .any(|account| account.identity == added.identity));
    assert_eq!(data.active_identity, original.active_identity);
    assert!(wallet.status().signer_unlocked);
    assert_eq!(fs::read(path).unwrap(), ciphertext);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn unchanged_file_does_not_forgive_tampered_cached_account_metadata() {
    let original = local_wallet();
    let data = original.data.as_ref().unwrap().clone();
    let directory = original.directory.clone();
    let target = data.wallets[0].id.clone();
    let path = storage::managed_wallet_path(&directory, &data.wallets[0]).unwrap();
    let ciphertext = fs::read(&path).unwrap();
    drop(original);
    for change_watch_only in [true, false] {
        let mut tampered = data.clone();
        if change_watch_only {
            tampered.accounts[0].watch_only = true;
        } else {
            let identity = keys::identity(&keys::public_key(&[b'z'; 55]).unwrap());
            tampered.accounts[0].identity = identity.clone();
            tampered.active_identity = Some(identity);
        }
        tampered.save(&directory).unwrap();
        let settings = fs::read(directory.join("settings.json")).unwrap();
        let mut wallet = Wallet::load(directory.clone()).unwrap();
        wallet.profile_id = Some(target.clone());
        assert!(wallet.check_wallet_file(&target).is_ok());
        assert!(wallet
            .begin_wallet_unlock(&target)
            .unwrap()
            .unlock("synthetic-wallet-password")
            .err()
            .unwrap()
            .contains("metadata"));
        assert!(wallet.unlocked.is_empty());
        assert_eq!(fs::read(directory.join("settings.json")).unwrap(), settings);
        assert_eq!(fs::read(&path).unwrap(), ciphertext);
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn missing_file_is_isolated_and_only_its_exact_backup_can_restore_it() {
    let mut original = local_wallet();
    original.disconnect();
    original
        .add_wallet(
            "Other wallet".into(),
            wallet_crypto::new(
                "other-wallet-password",
                keys::random_seed().unwrap(),
                "Other account".into(),
            )
            .unwrap(),
        )
        .unwrap();
    let directory = original.directory.clone();
    let data = original.data.as_ref().unwrap().clone();
    let target = data.wallets[0].id.clone();
    let other = data.wallets[1].id.clone();
    let target_path = storage::managed_wallet_path(&directory, &data.wallets[0]).unwrap();
    let other_path = storage::managed_wallet_path(&directory, &data.wallets[1]).unwrap();
    let encrypted = fs::read(&target_path).unwrap();
    let other_bytes = fs::read(&other_path).unwrap();
    let backup = directory.join("exact-backup.qubic-wallet");
    let wrong_backup = directory.join("other-backup.qubic-wallet");
    fs::write(&backup, &encrypted).unwrap();
    fs::write(&wrong_backup, &other_bytes).unwrap();
    fs::remove_file(&target_path).unwrap();
    drop(original);
    let mut wallet = Wallet::load(directory.clone()).unwrap();
    assert!(wallet.status().wallets[0].file_missing);
    assert!(wallet.status().wallets[1].file_error.is_none());
    assert!(!wallet
        .data
        .as_ref()
        .unwrap()
        .wallet_data
        .contains_key(&target));
    assert!(wallet
        .data
        .as_ref()
        .unwrap()
        .wallet_data
        .contains_key(&other));
    let authenticated = wallet
        .begin_wallet_unlock(&other)
        .unwrap()
        .unlock("other-wallet-password")
        .unwrap();
    assert!(!wallet.status().connected);
    wallet
        .finish_wallet_unlock(&other, authenticated, true, None)
        .unwrap();
    let other_identity = wallet
        .data
        .as_ref()
        .unwrap()
        .accounts
        .iter()
        .find(|account| account.wallet_id == other)
        .unwrap()
        .identity
        .clone();
    wallet.select_account(&other, &other_identity).unwrap();
    assert!(wallet.begin_wallet_unlock(&target).is_err());
    pending_review(&mut wallet, "other-remains-usable");
    assert!(wallet
        .approval("other-remains-usable", wallet.signer_generation)
        .is_ok());
    assert!(wallet
        .restore_wallet_file(&target, &backup)
        .unwrap_err()
        .contains("outside the current session"));
    assert!(wallet
        .approval("other-remains-usable", wallet.signer_generation)
        .is_ok());
    wallet.disconnect();
    assert!(wallet
        .restore_wallet_file(&target, &wrong_backup)
        .unwrap_err()
        .contains("different wallet file"));
    assert!(!target_path.exists());
    let settings = fs::read(directory.join("settings.json")).unwrap();
    wallet.restore_wallet_file(&target, &backup).unwrap();
    assert!(wallet.status().wallets[0].file_error.is_none());
    assert!(wallet.check_wallet_file(&target).is_ok());
    assert!(!wallet.unlocked.contains_key(&target));
    assert_eq!(
        wallet.active_selection(),
        (Some(other), Some(other_identity))
    );
    assert_eq!(fs::read(&target_path).unwrap(), encrypted);
    assert_eq!(fs::read(&backup).unwrap(), encrypted);
    assert_eq!(fs::read(&other_path).unwrap(), other_bytes);
    assert_eq!(fs::read(&wrong_backup).unwrap(), other_bytes);
    assert_eq!(fs::read(directory.join("settings.json")).unwrap(), settings);
    assert!(wallet
        .restore_wallet_file(&target, &backup)
        .unwrap_err()
        .contains("already exists"));
    assert_eq!(fs::read(&target_path).unwrap(), encrypted);
    fs::remove_file(target_path).unwrap();
    wallet
        .remove_wallet(wallet.signer_generation, &target, None)
        .unwrap();
    assert_eq!(wallet.data.as_ref().unwrap().wallets.len(), 1);
    assert_eq!(fs::read(other_path).unwrap(), other_bytes);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn unchanged_wallet_unlock_preserves_readonly_settings_and_saved_account_aliases() {
    let mut wallet = local_wallet();
    let mut data = wallet.data.as_ref().unwrap().clone();
    let target = data.wallets[0].id.clone();
    data.accounts[0].name = "Saved account alias".into();
    wallet.save_data(data).unwrap();
    wallet.lock_wallet(Some(target.clone())).unwrap();
    let before = serde_json::to_value(&wallet.data).unwrap();
    let path = wallet.directory.join("settings.json");
    let settings = fs::read(&path).unwrap();
    fs::create_dir(wallet.directory.join("settings.tmp")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
    }
    let authenticated = wallet
        .begin_wallet_unlock(&target)
        .unwrap()
        .unlock("synthetic-wallet-password")
        .unwrap();
    wallet
        .finish_wallet_unlock(&target, authenticated, false, None)
        .unwrap();
    assert!(wallet.status().signer_unlocked);
    assert_eq!(serde_json::to_value(&wallet.data).unwrap(), before);
    assert_eq!(fs::read(&path).unwrap(), settings);
    assert!(wallet.directory.join("settings.tmp").is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o400
        );
    }
    fs::remove_dir_all(wallet.directory).unwrap();
}

#[test]
fn adding_wallet_settings_failure_keeps_existing_wallet_and_reports_complete_new_file() {
    let mut wallet = local_wallet();
    let before = serde_json::to_value(&wallet.data).unwrap();
    let target = wallet.data.as_ref().unwrap().wallets[0].id.clone();
    let existing_path =
        storage::managed_wallet_path(&wallet.directory, wallet.wallet_info(&target).unwrap())
            .unwrap();
    let existing_bytes = fs::read(&existing_path).unwrap();
    let settings = fs::read(wallet.directory.join("settings.json")).unwrap();
    wallet.disconnect();
    let unlocked = wallet_crypto::new(
        "new-wallet-password",
        keys::random_seed().unwrap(),
        "Unsaved account".into(),
    )
    .unwrap();
    let ciphertext = unlocked.encode();
    let identity = unlocked.accounts()[0].identity.clone();
    fs::create_dir(wallet.directory.join("settings.tmp")).unwrap();
    let error = wallet
        .add_wallet("Unpublished wallet".into(), unlocked)
        .unwrap_err();
    assert_eq!(serde_json::to_value(&wallet.data).unwrap(), before);
    assert!(!wallet.status().connected && !wallet.status().signer_unlocked);
    assert!(wallet.unlocked.is_empty());
    assert_eq!(fs::read(&existing_path).unwrap(), existing_bytes);
    assert_eq!(
        fs::read(wallet.directory.join("settings.json")).unwrap(),
        settings
    );
    let files = fs::read_dir(wallet.directory.join("wallets"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path != &existing_path)
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 1);
    assert!(error.contains(files[0].to_str().unwrap()) && error.contains("import this file"));
    assert_eq!(fs::read(&files[0]).unwrap(), ciphertext);
    let recovered = wallet_crypto::unlock(&ciphertext, "new-wallet-password").unwrap();
    assert_eq!(recovered.accounts()[0].identity, identity);
    fs::remove_dir_all(wallet.directory).unwrap();
}
