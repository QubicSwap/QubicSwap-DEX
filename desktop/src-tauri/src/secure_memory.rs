//! Guarded libsodium allocations, inaccessible except during an exclusive scoped borrow.
//! Plaintext is locked in RAM. Windows encrypts idle bytes before unlocking their pages.
//!
//! This reduces exposure of retained secrets. Cryptographic routines can still copy bytes
//! to their own stack/registers; two XOR shares protect only against disclosure of one share.

use libsodium_sys as sodium;
use ring::rand::{SecureRandom, SystemRandom};
use std::{ptr::NonNull, slice};
#[cfg(windows)]
use windows_sys::Win32::{
    Security::Cryptography::{
        CryptProtectMemory, CryptUnprotectMemory, CRYPTPROTECTMEMORY_SAME_PROCESS,
    },
    System::Memory::VirtualUnlock,
};

/// Owns one guarded allocation. Secret bytes are never formatted or cloned.
pub struct ProtectedBytes {
    pointer: NonNull<u8>,
    len: usize,
}

// SAFETY: this is unique allocation ownership; access requires &mut self and scoped borrows
// cannot outlive the call. Moving ownership between threads does not grant shared access.
unsafe impl Send for ProtectedBytes {}

impl ProtectedBytes {
    /// Allocates zeroed locked bytes, then removes read/write access before returning.
    pub fn allocate(len: usize) -> Result<Self, String> {
        if len > isize::MAX as usize {
            return Err("Protected allocation is too large".into());
        }
        // SAFETY: sodium_init is thread-safe and must succeed before allocation APIs are used.
        if unsafe { sodium::sodium_init() } < 0 {
            return Err("Secure memory initialization failed".into());
        }
        // Keep an actual byte backing empty slices so locking is meaningful on every platform.
        #[cfg(not(windows))]
        let allocated_len = len.max(1);
        #[cfg(windows)]
        let allocated_len = len
            .max(1)
            .checked_add(15)
            .map(|size| size & !15)
            .filter(|size| *size <= u32::MAX as usize)
            .ok_or("Protected allocation is too large")?;
        // SAFETY: initialized libsodium owns the returned guarded allocation; null is checked.
        let pointer = NonNull::new(unsafe { sodium::sodium_malloc(allocated_len) }.cast::<u8>())
            .ok_or("Protected allocation failed")?;
        // SAFETY: the new allocation is writable and contains allocated_len accessible bytes.
        unsafe { sodium::sodium_memzero(pointer.as_ptr().cast(), allocated_len) };
        // sodium_malloc's implicit lock is best effort. This explicit checked lock is required.
        // SAFETY: pointer and length describe the live allocation, still writable here.
        if unsafe { sodium::sodium_mlock(pointer.as_ptr().cast(), allocated_len) } != 0 {
            // SAFETY: allocation contains only zeros, remains uniquely owned, and is freed
            // exactly once. No secret bytes have entered a buffer whose lock failed.
            unsafe { sodium::sodium_free(pointer.as_ptr().cast()) };
            return Err("Protected memory locking failed".into());
        }
        let allocation = Self { pointer, len };
        if let Err(error) = allocation.protect_idle() {
            // No secret has entered this allocation. Free without invoking its normal drop.
            unsafe { sodium::sodium_free(pointer.as_ptr().cast()) };
            std::mem::forget(allocation);
            return Err(error);
        }
        Ok(allocation)
    }

    fn allocated_len(&self) -> usize {
        #[cfg(windows)]
        return (self.len.max(1) + 15) & !15;
        #[cfg(not(windows))]
        self.len.max(1)
    }

    fn data_pointer(&self) -> *mut u8 {
        #[cfg(windows)]
        // Keep the logical slice next to the trailing guard despite encryption padding.
        return unsafe { self.pointer.as_ptr().add(self.allocated_len() - self.len) };
        #[cfg(not(windows))]
        self.pointer.as_ptr()
    }

    /// Windows cannot lock no-access pages, so only encrypted idle bytes may be pageable.
    fn protect_idle(&self) -> Result<(), String> {
        #[cfg(windows)]
        unsafe {
            if sodium::sodium_mprotect_readwrite(self.pointer.as_ptr().cast()) != 0 {
                return Err("Protected memory write access failed".into());
            }
            if CryptProtectMemory(
                self.pointer.as_ptr().cast(),
                self.allocated_len() as u32,
                CRYPTPROTECTMEMORY_SAME_PROCESS,
            ) == 0
            {
                sodium::sodium_memzero(self.pointer.as_ptr().cast(), self.allocated_len());
                return Err("Protected memory encryption failed".into());
            }
            // sodium_munlock also wipes; the ciphertext must survive this checked unlock.
            if VirtualUnlock(self.pointer.as_ptr().cast(), self.allocated_len()) == 0 {
                sodium::sodium_memzero(self.pointer.as_ptr().cast(), self.allocated_len());
                return Err("Protected memory unlocking failed".into());
            }
        }
        // SAFETY: the owner is live and no scoped borrow remains.
        if unsafe { sodium::sodium_mprotect_noaccess(self.pointer.as_ptr().cast()) } != 0 {
            return Err("Protected memory protection failed".into());
        }
        Ok(())
    }

    #[cfg(windows)]
    fn open_locked(&self) -> Result<(), String> {
        // No plaintext is exposed until the lock succeeds. Failed opening retains ciphertext.
        let error = unsafe {
            if sodium::sodium_mprotect_readwrite(self.pointer.as_ptr().cast()) != 0 {
                Some("Protected memory write access failed")
            } else if sodium::sodium_mlock(self.pointer.as_ptr().cast(), self.allocated_len()) != 0
            {
                Some("Protected memory locking failed")
            } else {
                None
            }
        };
        if let Some(error) = error {
            if unsafe { sodium::sodium_mprotect_noaccess(self.pointer.as_ptr().cast()) } != 0 {
                std::process::abort();
            }
            return Err(error.into());
        }
        // SAFETY: the full padded region is writable and locked. Failed decryption may have
        // changed bytes, so wipe and stop rather than retain an unknown secret state.
        if unsafe {
            CryptUnprotectMemory(
                self.pointer.as_ptr().cast(),
                self.allocated_len() as u32,
                CRYPTPROTECTMEMORY_SAME_PROCESS,
            )
        } == 0
        {
            unsafe { sodium::sodium_memzero(self.pointer.as_ptr().cast(), self.allocated_len()) };
            std::process::abort();
        }
        Ok(())
    }

    /// Copies a transient source into guarded memory; the caller owns wiping the source.
    pub fn from_slice(source: &[u8]) -> Result<Self, String> {
        let mut allocation = Self::allocate(source.len())?;
        allocation.with_write(|bytes| {
            bytes.copy_from_slice(source);
            Ok(())
        })?;
        Ok(allocation)
    }

    pub fn with_read<T>(
        &mut self,
        operation: impl FnOnce(&[u8]) -> Result<T, String>,
    ) -> Result<T, String> {
        #[cfg(windows)]
        self.open_locked()?;
        // Restore no-access even if the opening transition fails partway through the region.
        let guard = AccessGuard(self);
        // SAFETY: exclusive receiver prevents overlapping protection changes or mutable access.
        if unsafe { sodium::sodium_mprotect_readonly(guard.0.pointer.as_ptr().cast()) } != 0 {
            return Err("Protected memory read access failed".into());
        }
        // SAFETY: readonly protection succeeded; uniquely owned allocation has len bytes,
        // len <= isize::MAX, and the slice lifetime is bounded by this exclusive scoped call.
        operation(unsafe { slice::from_raw_parts(guard.0.data_pointer(), guard.0.len) })
    }

    pub fn with_write<T>(
        &mut self,
        operation: impl FnOnce(&mut [u8]) -> Result<T, String>,
    ) -> Result<T, String> {
        #[cfg(windows)]
        self.open_locked()?;
        let guard = AccessGuard(self);
        // SAFETY: exclusive receiver prevents all competing accesses and protection changes.
        if unsafe { sodium::sodium_mprotect_readwrite(guard.0.pointer.as_ptr().cast()) } != 0 {
            return Err("Protected memory write access failed".into());
        }
        // SAFETY: readwrite protection succeeded; unique allocation ownership and &mut self
        // ensure the mutable slice has no aliases and cannot outlive the scoped operation.
        operation(unsafe { slice::from_raw_parts_mut(guard.0.data_pointer(), guard.0.len) })
    }
}

/// Restores no-access protection on success, returned error, and panic unwinding.
struct AccessGuard<'a>(&'a mut ProtectedBytes);

impl Drop for AccessGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: the borrowed operation has ended; allocation is still uniquely owned and live.
        if self.0.protect_idle().is_err() {
            // Continuing would retain readable secret memory. Abort rather than panic (which
            // could itself occur during unwinding) or silently violate the protection invariant.
            std::process::abort();
        }
    }
}

impl Drop for ProtectedBytes {
    fn drop(&mut self) {
        // SAFETY: unique ownership and &mut self mean all scoped borrows have ended. Check
        // writable access before touching pages that are normally protected as no-access.
        if unsafe { sodium::sodium_mprotect_readwrite(self.pointer.as_ptr().cast()) } != 0 {
            std::process::abort();
        }
        // SAFETY: wipe the entire backing region, including Windows encryption padding.
        unsafe { sodium::sodium_memzero(self.pointer.as_ptr().cast(), self.allocated_len()) };
        #[cfg(not(windows))]
        let unlocked =
            unsafe { sodium::sodium_munlock(self.pointer.as_ptr().cast(), self.allocated_len()) };
        // Windows idle ciphertext was already explicitly unlocked before becoming no-access.
        // SAFETY: free exactly once after explicit wipe, using the original sodium_malloc pointer.
        unsafe { sodium::sodium_free(self.pointer.as_ptr().cast()) };
        #[cfg(not(windows))]
        if unlocked != 0 {
            std::process::abort();
        }
    }
}

/// Two independent guarded allocations containing random r and key XOR r.
/// This is standard two-share XOR secret sharing (Boneh–Shoup 0.6, exercise 2.19).
pub struct FragmentedKey {
    random: ProtectedBytes,
    masked: ProtectedBytes,
}

impl FragmentedKey {
    pub fn from_secret(secret: &mut ProtectedBytes) -> Result<Self, String> {
        secret.with_read(Self::from_slice)
    }

    /// Splits a transient 32-byte key; the caller must wipe the original source afterward.
    pub fn from_slice(secret: &[u8]) -> Result<Self, String> {
        if secret.len() != 32 {
            return Err("Protected key must contain 32 bytes".into());
        }
        let mut random = ProtectedBytes::allocate(32)?;
        random.with_write(|bytes| {
            SystemRandom::new()
                .fill(bytes)
                .map_err(|_| "Protected key randomness failed".to_string())
        })?;
        let mut masked = ProtectedBytes::allocate(32)?;
        random.with_read(|random| {
            masked.with_write(|masked| {
                for i in 0..32 {
                    masked[i] = secret[i] ^ random[i];
                }
                Ok(())
            })
        })?;
        Ok(Self { random, masked })
    }

    /// Reconstructs only into a third locked allocation, wipes it when this call ends, and
    /// keeps both retained shares no-access while the caller uses the reconstructed key.
    pub fn with_key<T>(
        &mut self,
        operation: impl FnOnce(&[u8; 32]) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut reconstructed = ProtectedBytes::allocate(32)?;
        self.random.with_read(|random| {
            self.masked.with_read(|masked| {
                reconstructed.with_write(|secret| {
                    for i in 0..32 {
                        secret[i] = random[i] ^ masked[i];
                    }
                    Ok(())
                })
            })
        })?;
        reconstructed.with_read(|secret| {
            let secret = secret
                .try_into()
                .map_err(|_| "Protected key length is invalid".to_string())?;
            operation(secret)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_buffers_survive_repeated_access_and_thread_handoff() {
        for len in [0, 1, 15, 16, 17, 32, 55, 4095, 4096, 4097] {
            let mut bytes = ProtectedBytes::from_slice(&vec![37; len]).unwrap();
            for _ in 0..3 {
                bytes
                    .with_read(|value| {
                        assert_eq!(value, vec![37; len]);
                        Ok(())
                    })
                    .unwrap();
                bytes
                    .with_write(|value| {
                        value.fill(37);
                        Ok(())
                    })
                    .unwrap();
            }
            std::thread::spawn(move || {
                bytes
                    .with_read(|value| {
                        assert_eq!(value, vec![37; len]);
                        Ok(())
                    })
                    .unwrap();
            })
            .join()
            .unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_plaintext_is_locked_and_idle_bytes_are_encrypted() {
        use windows_sys::Win32::System::{
            ProcessStatus::{QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION},
            Threading::GetCurrentProcess,
        };
        let mut bytes = ProtectedBytes::from_slice(&[37; 55]).unwrap();
        for _ in 0..3 {
            bytes
                .with_read(|value| {
                    assert_eq!(value, &[37; 55]);
                    let mut page = PSAPI_WORKING_SET_EX_INFORMATION {
                        VirtualAddress: value.as_ptr() as *mut _,
                        ..Default::default()
                    };
                    assert_ne!(
                        unsafe {
                            QueryWorkingSetEx(
                                GetCurrentProcess(),
                                (&mut page as *mut PSAPI_WORKING_SET_EX_INFORMATION).cast(),
                                std::mem::size_of_val(&page) as u32,
                            )
                        },
                        0
                    );
                    let flags = unsafe { page.VirtualAttributes.Flags };
                    // PSAPI_WORKING_SET_EX_BLOCK: Valid is bit 0, Locked is bit 22.
                    assert_ne!(flags & 1, 0);
                    assert_ne!(flags & (1 << 22), 0);
                    Ok(())
                })
                .unwrap();
            // Inspect ciphertext without decrypting; restore no-access before normal use/drop.
            assert_eq!(
                unsafe { sodium::sodium_mprotect_readonly(bytes.pointer.as_ptr().cast()) },
                0
            );
            assert_ne!(
                unsafe { slice::from_raw_parts(bytes.data_pointer(), bytes.len) },
                &[37; 55]
            );
            assert_eq!(
                unsafe { sodium::sodium_mprotect_noaccess(bytes.pointer.as_ptr().cast()) },
                0
            );
        }
    }

    fn run_child(test: &str, variable: &str, mode: &str) -> std::process::ExitStatus {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(variable, mode)
            .status()
            .unwrap()
    }

    #[test]
    fn protected_bytes_and_fragmented_keys_round_trip() {
        let mut secret = ProtectedBytes::from_slice(&[7; 32]).unwrap();
        let mut first = FragmentedKey::from_secret(&mut secret).unwrap();
        let mut second = FragmentedKey::from_secret(&mut secret).unwrap();
        assert_ne!(first.random.pointer, first.masked.pointer);
        assert_ne!(first.random.pointer, second.random.pointer);
        first
            .with_key(|key| {
                assert_eq!(key, &[7; 32]);
                Ok(())
            })
            .unwrap();
        assert!(first.with_key::<()>(|_| Err("expected".into())).is_err());
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = first.with_key::<()>(|_| panic!("expected"));
        }))
        .is_err());
        first
            .with_key(|key| {
                assert_eq!(key, &[7; 32]);
                Ok(())
            })
            .unwrap();
        second
            .with_key(|key| {
                assert_eq!(key, &[7; 32]);
                Ok(())
            })
            .unwrap();
        first
            .random
            .with_read(|first_share| {
                second.random.with_read(|second_share| {
                    assert_ne!(first_share, second_share);
                    Ok(())
                })
            })
            .unwrap();
        assert!(FragmentedKey::from_slice(&[0; 31]).is_err());
        assert!(ProtectedBytes::allocate(usize::MAX).is_err());
        let mut empty = ProtectedBytes::allocate(0).unwrap();
        empty
            .with_read(|bytes| {
                assert!(bytes.is_empty());
                Ok(())
            })
            .unwrap();
    }

    // Exercise page protection in a subprocess so an expected fault cannot kill the test runner.
    #[cfg(any(unix, windows))]
    #[test]
    fn operating_system_enforces_scoped_protection() {
        const CHILD_MODE: &str = "QUBIC_PROTECTED_MEMORY_TEST_MODE";
        if let Ok(mode) = std::env::var(CHILD_MODE) {
            let mut bytes = ProtectedBytes::from_slice(&[19; 55]).unwrap();
            let pointer = bytes.data_pointer();
            match mode.as_str() {
                "idle" => {}
                "error" => {
                    assert!(bytes.with_read::<()>(|_| Err("expected".into())).is_err());
                }
                "panic" => {
                    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let _ = bytes.with_write::<()>(|_| panic!("expected"));
                    }))
                    .is_err());
                }
                "readonly" => {
                    bytes
                        .with_read(|_| {
                            // SAFETY: test intentionally violates OS readonly protection in a child.
                            unsafe { std::ptr::write_volatile(pointer, 20) };
                            Ok(())
                        })
                        .unwrap();
                    panic!("readonly protection did not fault");
                }
                "overflow" => {
                    bytes
                        .with_write(|value| {
                            // SAFETY: intentionally crosses the exact logical end in a child.
                            unsafe {
                                std::ptr::write_volatile(value.as_mut_ptr().add(value.len()), 20)
                            };
                            Ok(())
                        })
                        .unwrap();
                    panic!("trailing guard did not fault");
                }
                _ => panic!("invalid child test mode"),
            }
            // SAFETY: test intentionally reads a no-access page in a disposable child process.
            unsafe { std::ptr::read_volatile(pointer) };
            panic!("no-access protection did not fault");
        }
        for mode in ["idle", "error", "panic", "readonly", "overflow"] {
            let status = run_child(
                "secure_memory::tests::operating_system_enforces_scoped_protection",
                CHILD_MODE,
                mode,
            );
            #[cfg(unix)]
            use std::os::unix::process::ExitStatusExt;
            #[cfg(unix)]
            assert!(
                matches!(status.signal(), Some(7 | 10 | 11)),
                "{mode}: {status}"
            );
            #[cfg(windows)]
            assert_eq!(
                status.code(),
                Some(windows_sys::Win32::Foundation::STATUS_ACCESS_VIOLATION),
                "{mode}: {status}"
            );
        }
    }

    // Lowering the child's OS limit exercises a real sodium_mlock failure without changing
    // the test runner's limits. Linux runners must not hold CAP_IPC_LOCK, which bypasses it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn allocation_rejects_operating_system_lock_failure() {
        const CHILD_MODE: &str = "QUBIC_MEMORY_LOCK_FAILURE_TEST_MODE";
        if std::env::var(CHILD_MODE).as_deref() == Ok("memlock-zero") {
            let limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: limit points to a valid structure; only this disposable child is affected.
            assert_eq!(
                unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &limit) },
                0,
                "Could not lower the child memory-lock limit: {}",
                std::io::Error::last_os_error()
            );
            let error = ProtectedBytes::allocate(32).err();
            assert_eq!(
                error.as_deref(),
                Some("Protected memory locking failed"),
                "Expected the OS to reject locking; Linux must run without CAP_IPC_LOCK"
            );
            return;
        }
        let status = run_child(
            "secure_memory::tests::allocation_rejects_operating_system_lock_failure",
            CHILD_MODE,
            "memlock-zero",
        );
        assert!(status.success(), "Memory-lock failure child: {status}");
    }
}
