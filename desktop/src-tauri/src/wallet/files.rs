//! Working-file identity, password authentication and public account cache refresh.

use super::*;

/// Ciphertext and public account metadata for authentication outside the wallet lock.
pub(super) struct SavedWalletFile {
    bytes: Vec<u8>,
    accounts: Vec<Account>,
}
impl SavedWalletFile {
    pub(super) fn unlock(self, password: &str) -> Result<Unlocked, String> {
        let unlocked = wallet_crypto::unlock(&self.bytes, password)?;
        self.check_accounts(&unlocked)?;
        Ok(unlocked)
    }
    fn check_accounts(&self, unlocked: &Unlocked) -> Result<(), String> {
        let mut unmatched: Vec<_> = unlocked.accounts().iter().collect();
        for account in &self.accounts {
            let index = unmatched
                .iter()
                .position(|saved| {
                    saved.identity == account.identity && saved.watch_only == account.watch_only
                })
                .ok_or("Wallets do not match the profile metadata")?;
            unmatched.remove(index);
        }
        if !unmatched.is_empty() {
            return Err("Wallets do not match the profile metadata".into());
        }
        Ok(())
    }
}

/// A changed working file may refresh public metadata only after password authentication.
pub(super) struct WalletUnlock {
    saved: SavedWalletFile,
    hash: String,
    refresh_accounts: bool,
}
pub(super) struct AuthenticatedWallet {
    wallet: Unlocked,
    hash: String,
    refresh_accounts: bool,
}
impl WalletUnlock {
    pub(super) fn unlock(self, password: &str) -> Result<AuthenticatedWallet, String> {
        let wallet = wallet_crypto::unlock(&self.saved.bytes, password)?;
        if !self.refresh_accounts {
            self.saved.check_accounts(&wallet)?;
        }
        Ok(AuthenticatedWallet {
            wallet,
            hash: self.hash,
            refresh_accounts: self.refresh_accounts,
        })
    }
}

impl AuthenticatedWallet {
    pub(super) fn into_hash(self) -> String {
        self.hash
    }
}

impl Wallet {
    /// A signed-out management task may authenticate the current file without opening a session.
    pub(super) fn begin_profile_management(&self, wallet_id: &str) -> Result<WalletUnlock, String> {
        self.signed_out()?;
        let unlock = self.read_wallet_unlock(wallet_id)?;
        if unlock.refresh_accounts {
            return Err(
                "Profile file changed. Sign in to reload it before backing it up or deleting it."
                    .into(),
            );
        }
        Ok(unlock)
    }

    pub(super) fn check_profile_removal(
        &self,
        generation: u64,
        wallet_id: &str,
        expected_hash: Option<&str>,
    ) -> Result<(), String> {
        self.check_signer_generation(generation)?;
        self.signed_out()?;
        self.wallet_info(wallet_id)?;
        if let Some(hash) = expected_hash {
            self.check_file_hash(wallet_id, hash)?;
        }
        Ok(())
    }

    /// Unregister the profile before deleting its authenticated working file.
    pub(super) fn remove_wallet(
        &mut self,
        generation: u64,
        wallet_id: &str,
        expected_hash: Option<&str>,
    ) -> Result<(), String> {
        self.check_profile_removal(generation, wallet_id, expected_hash)?;
        let info = self.wallet_info(wallet_id)?.clone();
        let deletion = if let Some(hash) = expected_hash {
            if info.file_hash != hash {
                return Err(
                    "Profile file changed. Sign in to reload it before deleting it.".into(),
                );
            }
            Some((storage::managed_wallet_path(&self.directory, &info)?, hash))
        } else {
            None
        };
        let mut data = self.data.clone().ok_or("Wallet not configured")?;
        data.wallets.retain(|wallet| wallet.id != wallet_id);
        data.accounts
            .retain(|account| account.wallet_id != wallet_id);
        data.wallet_data.remove(wallet_id);
        if data.active_wallet_id.as_deref() == Some(wallet_id) {
            data.active_wallet_id = None;
            data.active_identity = None;
        }
        self.save_data(data)?;
        self.signer_generation += 1;
        if let Some((path, hash)) = deletion {
            let delete = || {
                let bytes = storage::read_wallet_file(&self.directory, &info)?;
                if storage::ciphertext_hash(&bytes) != hash {
                    return Err("The file changed during removal".into());
                }
                storage::remove_wallet_file(&self.directory, &info)
            };
            delete().map_err(|error| {
                format!("Profile removed from QubicSwap, but its encrypted file was not deleted at {}: {error}", path.display())
            })?;
        }
        Ok(())
    }

    /// Copy only the file version authorized before the Save dialog opened.
    pub(super) fn save_backup_copy(
        &self,
        generation: u64,
        wallet_id: &str,
        expected_hash: &str,
        destination: &Path,
    ) -> Result<(), String> {
        self.check_signer_generation(generation)?;
        if self.profile_id.is_some() {
            self.active_profile(wallet_id)?;
        }
        let bytes = self.check_file_hash(wallet_id, expected_hash)?;
        wallet_file::write(
            destination,
            &self.directory,
            &bytes,
            wallet_file::WriteMode::Replace,
        )?;
        self.check_file_hash(wallet_id, expected_hash)?;
        Ok(())
    }

    pub(super) fn check_file_hash(
        &self,
        wallet_id: &str,
        expected_hash: &str,
    ) -> Result<Vec<u8>, String> {
        let bytes = self.read_wallet_file(wallet_id)?;
        if storage::ciphertext_hash(&bytes) != expected_hash {
            return Err("Profile file changed during the operation. Try again.".into());
        }
        Ok(bytes)
    }
    /// File edits apply only to the original session, selection and working file.
    pub(super) fn check_wallet_edit(
        &self,
        generation: u64,
        active: &(Option<String>, Option<String>),
        wallet_id: &str,
    ) -> Result<(), String> {
        self.check_seed_context(generation, active)?;
        self.active_profile(wallet_id)?;
        self.check_wallet_file(wallet_id)
    }
    /// Publish the new encrypted file before its public cache, then require a fresh unlock.
    pub(super) fn finish_password_change(
        &mut self,
        generation: u64,
        active: &(Option<String>, Option<String>),
        wallet_id: &str,
        encrypted: Vec<u8>,
    ) -> Result<(), String> {
        self.check_wallet_edit(generation, active, wallet_id)?;
        let data = self.data.clone().ok_or("Wallet not configured")?;
        self.save_wallet_edit(data, wallet_id, encrypted,
            "The NEW password now applies to the encrypted profile file. Unlock with the NEW password to reload it, then save a new backup")
    }
    /// Remove only the authenticated account, keeping its wallet available even when empty.
    pub(super) fn finish_account_removal(
        &mut self,
        generation: u64,
        active: &(Option<String>, Option<String>),
        wallet_id: &str,
        removed: &wallet_crypto::Account,
        encrypted: Vec<u8>,
    ) -> Result<(), String> {
        self.check_wallet_edit(generation, active, wallet_id)?;
        let mut data = self.data.clone().ok_or("Wallet not configured")?;
        let index = data
            .accounts
            .iter()
            .position(|account| {
                account.wallet_id == wallet_id
                    && account.identity == removed.identity
                    && account.watch_only == removed.watch_only
            })
            .ok_or("Unknown wallet")?;
        data.accounts.remove(index);
        if data.active_wallet_id.as_deref() == Some(wallet_id)
            && data.active_identity.as_deref() == Some(removed.identity.as_str())
        {
            let next = data
                .accounts
                .iter()
                .find(|account| account.wallet_id == wallet_id);
            data.active_identity = next.map(|account| account.identity.clone());
            data.active_wallet_id = next.map(|account| account.wallet_id.clone());
        }
        self.save_wallet_edit(data, wallet_id, encrypted,
            "Wallet removed from the encrypted profile file. Unlock with the profile password to reload the remaining wallets")
    }
    /// Replace the encrypted file before its cache, dropping only the edited wallet's signer.
    fn save_wallet_edit(
        &mut self,
        mut data: WalletData,
        wallet_id: &str,
        encrypted: Vec<u8>,
        published_help: &str,
    ) -> Result<(), String> {
        let info = data
            .wallets
            .iter_mut()
            .find(|wallet| wallet.id == wallet_id)
            .ok_or("Unknown profile")?;
        if let Err(error) = storage::replace_wallet_file(&self.directory, info, &encrypted) {
            // A directory flush can fail after the atomic replacement has already published.
            if self
                .read_wallet_file(wallet_id)
                .is_ok_and(|bytes| bytes == encrypted)
            {
                self.invalidate_wallet(wallet_id);
                return Err(format!(
                    "{published_help}. Saving could not be completed: {error}"
                ));
            }
            return Err(error);
        }
        data.wallet_data
            .insert(wallet_id.into(), STANDARD.encode(encrypted));
        self.invalidate_wallet(wallet_id);
        self.save_data(data).map_err(|error| {
            format!("{published_help}. Wallet settings could not be updated: {error}")
        })
    }
    pub(super) fn wallet_file_missing(&self, wallet_id: &str) -> Result<bool, String> {
        let path = storage::managed_wallet_path(&self.directory, self.wallet_info(wallet_id)?)?;
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(_) => Err("Could not locate profile file".into()),
        }
    }
    pub(super) fn read_wallet_file(&self, wallet_id: &str) -> Result<Vec<u8>, String> {
        let info = self.wallet_info(wallet_id)?;
        if self.wallet_file_missing(wallet_id)? {
            return Err(format!(
                "Profile file is missing: {}. Restore the file or import a backup.",
                info.file_name
            ));
        }
        storage::read_wallet_file(&self.directory, info)
    }
    /// Retained keys apply only to the exact encrypted file that was authenticated.
    pub(super) fn check_wallet_file(&self, wallet_id: &str) -> Result<(), String> {
        let bytes = self.read_wallet_file(wallet_id)?;
        if storage::ciphertext_hash(&bytes) != self.wallet_info(wallet_id)?.file_hash {
            return Err("Profile file changed. Unlock it again to reload its wallets.".into());
        }
        Ok(())
    }
    pub(super) fn invalidate_wallet(&mut self, wallet_id: &str) {
        self.unlocked.remove(wallet_id);
        self.signer_generation += 1;
        if self.active_selection().0.as_deref() == Some(wallet_id) {
            self.cancel("Profile file changed or became unavailable");
        }
    }
    pub(super) fn begin_wallet_unlock(&mut self, wallet_id: &str) -> Result<WalletUnlock, String> {
        if self.profile_id.is_some() {
            self.active_profile(wallet_id)?;
        }
        self.wallet_info(wallet_id)?;
        let unlock = self.read_wallet_unlock(wallet_id);
        if !unlock.as_ref().is_ok_and(|unlock| !unlock.refresh_accounts) {
            self.invalidate_wallet(wallet_id);
        }
        unlock
    }
    fn read_wallet_unlock(&self, wallet_id: &str) -> Result<WalletUnlock, String> {
        let bytes = self.read_wallet_file(wallet_id)?;
        let hash = storage::ciphertext_hash(&bytes);
        let refresh_accounts = hash != self.wallet_info(wallet_id)?.file_hash;
        Ok(WalletUnlock {
            saved: SavedWalletFile {
                bytes,
                accounts: self
                    .data
                    .as_ref()
                    .unwrap()
                    .accounts
                    .iter()
                    .filter(|account| account.wallet_id == wallet_id)
                    .cloned()
                    .collect(),
            },
            hash,
            refresh_accounts,
        })
    }
    pub(super) fn finish_wallet_unlock(
        &mut self,
        wallet_id: &str,
        authenticated: AuthenticatedWallet,
        connect: bool,
        timeout: Option<UnlockTimeout>,
    ) -> Result<(), String> {
        if connect {
            self.signed_out()?;
        } else {
            self.active_profile(wallet_id)?;
            if matches!(timeout, Some(UnlockTimeout::Profile(_))) && self.pending.is_some() {
                return Err(
                    "Change the signing timeout in Settings after the transaction review".into(),
                );
            }
        }
        if storage::ciphertext_hash(&self.read_wallet_file(wallet_id)?) != authenticated.hash {
            self.invalidate_wallet(wallet_id);
            return Err("Profile file changed during unlock. Try again.".into());
        }
        let mut data = self.data.clone().ok_or("Wallet not configured")?;
        let accounts: Vec<_> = authenticated
            .wallet
            .accounts()
            .iter()
            .map(|account| Account {
                identity: account.identity.clone(),
                name: account.name.clone(),
                watch_only: account.watch_only,
                wallet_id: wallet_id.into(),
            })
            .collect();
        if authenticated.refresh_accounts {
            data.accounts
                .retain(|account| account.wallet_id != wallet_id);
            data.accounts.extend(accounts.iter().cloned());
            data.wallets
                .iter_mut()
                .find(|wallet| wallet.id == wallet_id)
                .unwrap()
                .file_hash = authenticated.hash;
        }
        data.wallet_data.insert(
            wallet_id.into(),
            STANDARD.encode(authenticated.wallet.encode()),
        );
        let previous_selection = self.active_selection();
        if (connect || authenticated.refresh_accounts)
            && (data.active_wallet_id.as_deref() != Some(wallet_id)
                || !accounts
                    .iter()
                    .any(|account| Some(&account.identity) == data.active_identity.as_ref()))
        {
            data.active_identity = accounts.first().map(|account| account.identity.clone());
            data.active_wallet_id = accounts.first().map(|account| account.wallet_id.clone());
        }
        if authenticated.refresh_accounts
            || (data.active_wallet_id.clone(), data.active_identity.clone()) != previous_selection
        {
            self.save_data(data)?;
        } else {
            self.data = Some(data);
        }
        let signing_timeout = timeout.map(|choice| match choice {
            UnlockTimeout::Profile(timeout) | UnlockTimeout::NativeTransaction(timeout) => timeout,
        });
        if connect {
            self.enter_profile(wallet_id, signing_timeout.unwrap_or_default());
        } else {
            self.signer_generation += 1;
            if let Some(timeout) = signing_timeout {
                self.signing_timeout = timeout;
            }
        }
        self.unlocked.insert(
            wallet_id.into(),
            SigningWallet::new(authenticated.wallet, self.signing_timeout),
        );
        Ok(())
    }
    /// Restore an identical missing working file without moving or changing the chosen backup.
    pub(super) fn restore_wallet_file(
        &mut self,
        wallet_id: &str,
        source: &Path,
    ) -> Result<(), String> {
        self.check_restore_target(wallet_id)?;
        let info = self.wallet_info(wallet_id)?;
        let path = storage::managed_wallet_path(&self.directory, info)?;
        let bytes = input::read_wallet_file(source)?;
        if storage::ciphertext_hash(&bytes) != info.file_hash {
            return Err(
                "This is a different profile file. Import it as a separate profile.".into(),
            );
        }
        std::fs::create_dir_all(self.directory.join("wallets"))
            .map_err(|_| "Could not create wallet storage")?;
        wallet_file::write_managed(&path, &bytes, wallet_file::WriteMode::CreateNew)?;
        self.data
            .as_mut()
            .unwrap()
            .wallet_data
            .insert(wallet_id.into(), STANDARD.encode(bytes));
        Ok(())
    }
    pub(super) fn check_restore_target(&self, wallet_id: &str) -> Result<(), String> {
        if self.profile_id.is_some() {
            self.active_profile(wallet_id)?;
        }
        if !self.wallet_file_missing(wallet_id)? {
            return Err("The profile file already exists. Unlock it to reload its wallets.".into());
        }
        Ok(())
    }

    pub(super) fn saved_wallet_file(&self, wallet_id: &str) -> Result<SavedWalletFile, String> {
        let bytes = self.read_wallet_file(wallet_id)?;
        if storage::ciphertext_hash(&bytes) != self.wallet_info(wallet_id)?.file_hash {
            return Err("Profile file changed. Unlock it again to reload its wallets.".into());
        }
        let data = self.data.as_ref().ok_or("Wallet not configured")?;
        Ok(SavedWalletFile {
            bytes,
            accounts: data
                .accounts
                .iter()
                .filter(|account| account.wallet_id == wallet_id)
                .cloned()
                .collect(),
        })
    }
}
