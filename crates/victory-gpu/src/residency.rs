//! Host-memory admission for speculative texture work and reusable upload storage.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
static PRESSURED: AtomicBool = AtomicBool::new(false);
static HEADROOM: AtomicU64 = AtomicU64::new(u64::MAX);
static SHARED_VRAM_PRESSURED: AtomicBool = AtomicBool::new(false);
static SHARED_VRAM_CRITICAL: AtomicBool = AtomicBool::new(false);

fn memory_status() -> Option<MEMORYSTATUSEX> {
    // SAFETY: the API initializes the fields of a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status)
}

// The texture sweep may run for seconds inside a single submitted frame.
static NEXT_COMMIT_SAMPLE: AtomicU64 = AtomicU64::new(0);
static AVAILABLE_COMMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static TOTAL_COMMIT: AtomicU64 = AtomicU64::new(0);
static RETRY_UPLOAD_AT: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "diagnostics")]
enum UploadDenial {
    AllocationCooldown,
    SharedBudget,
    CommitReserve,
}

#[cfg(feature = "diagnostics")]
struct UploadDenials([AtomicU64; 3]);

#[cfg(feature = "diagnostics")]
impl UploadDenials {
    const fn new() -> Self {
        Self([const { AtomicU64::new(0) }; 3])
    }

    fn note(&self, reason: UploadDenial) {
        self.0[reason as usize].fetch_add(1, Ordering::Relaxed);
    }

    fn take(&self) -> [u64; 3] {
        self.0.each_ref().map(|n| n.swap(0, Ordering::Relaxed))
    }
}

#[cfg(feature = "diagnostics")]
static PASS_DENIALS: UploadDenials = UploadDenials::new();
#[cfg(feature = "diagnostics")]
static STAGING_DENIALS: UploadDenials = UploadDenials::new();

/// Report checks rejected since the last texture meter. A staging request can
/// reach more than one check, so these counts are not unique uploads.
#[cfg(feature = "diagnostics")]
pub(crate) fn log_upload_denials() {
    let pass @ [pass_cooldown, pass_shared, pass_commit] = PASS_DENIALS.take();
    let staging @ [staging_cooldown, staging_shared, staging_commit] = STAGING_DENIALS.take();
    if pass != [0; 3] || staging != [0; 3] {
        tracing::info!(
            pass_cooldown, pass_shared, pass_commit, staging_cooldown, staging_shared, staging_commit,
            "texture upload admission checks denied"
        );
    }
}

pub(crate) fn allocation_error(error: &windows::core::Error) {
    if error.code() == windows::Win32::Foundation::E_OUTOFMEMORY {
        RETRY_UPLOAD_AT.fetch_max(crate::host::coarse_ms().saturating_add(500), Ordering::Relaxed);
    }
}

thread_local! {
    static STAGING_DEFERRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn note_staging_deferred() {
    STAGING_DEFERRED.set(true);
}

pub(crate) fn take_staging_deferred() -> bool {
    STAGING_DEFERRED.replace(false)
}

pub(crate) fn upload_refused() -> bool {
    crate::host::coarse_ms() < RETRY_UPLOAD_AT.load(Ordering::Relaxed)
}

fn sample_commit_pair(now: u64) -> (u64, u64) {
    let next = NEXT_COMMIT_SAMPLE.load(Ordering::Relaxed);
    if now >= next
        && NEXT_COMMIT_SAMPLE
            .compare_exchange(next, now.saturating_add(32), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        && let Some(status) = memory_status()
    {
        AVAILABLE_COMMIT.store(status.ullAvailPageFile, Ordering::Relaxed);
        TOTAL_COMMIT.store(status.ullTotalPageFile, Ordering::Relaxed);
    }
    (AVAILABLE_COMMIT.load(Ordering::Relaxed), TOTAL_COMMIT.load(Ordering::Relaxed))
}

fn has_upload_reserve(commit: u64, total_commit: u64, bake: bool) -> bool {
    // Percentage-based commit reserve (scales across 16-64+ GiB hosts) so
    // transitions retain headroom for command allocators and shader compiles.
    let floor = if bake {
        (total_commit / 40).clamp(384 * MIB, 1024 * MIB)
    } else {
        (total_commit / 20).clamp(1024 * MIB, 3072 * MIB)
    };
    commit >= floor
}

fn has_growth_reserve(commit: u64, total_commit: u64, bake: bool) -> bool {
    // Growing a fresh 64 MiB upload block for speculative bindless prefetch
    // requires more commit headroom than reusing already-committed pool slices.
    let floor = if bake {
        (total_commit / 32).clamp(512 * MIB, 1536 * MIB)
    } else {
        (total_commit * 8 / 100).clamp(1536 * MIB, 4096 * MIB)
    };
    commit >= floor
}

/// Leave commit and WDDM shared GPU memory for game allocations and submissions
/// already in flight while still letting bindless textures and one-shot material
/// bakes upload.
pub(crate) fn admit_texture_pass(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        #[cfg(feature = "diagnostics")]
        PASS_DENIALS.note(UploadDenial::AllocationCooldown);
        return false;
    }
    if !bake && shared_vram_critical() {
        #[cfg(feature = "diagnostics")]
        PASS_DENIALS.note(UploadDenial::SharedBudget);
        return false;
    }
    let (avail, total) = sample_commit_pair(now);
    let admitted = has_upload_reserve(avail, total, bake);
    #[cfg(feature = "diagnostics")]
    if !admitted {
        PASS_DENIALS.note(UploadDenial::CommitReserve);
    }
    admitted
}

/// Whether the staging allocator may commit a brand-new OS upload buffer
/// (reusing existing free ranges in already-committed pool blocks stays open
/// whenever `admit_texture_pass` is true).
pub(crate) fn allow_staging_growth(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        #[cfg(feature = "diagnostics")]
        STAGING_DENIALS.note(UploadDenial::AllocationCooldown);
        return false;
    }
    if !bake && shared_vram_pressured() {
        #[cfg(feature = "diagnostics")]
        STAGING_DENIALS.note(UploadDenial::SharedBudget);
        return false;
    }
    let (avail, total) = sample_commit_pair(now);
    let admitted = has_growth_reserve(avail, total, bake);
    #[cfg(feature = "diagnostics")]
    if !admitted {
        STAGING_DENIALS.note(UploadDenial::CommitReserve);
    }
    admitted
}

pub(crate) fn limited_host_ram() -> bool {
    static LIMITED: OnceLock<bool> = OnceLock::new();
    *LIMITED.get_or_init(|| memory_status().is_some_and(|s| s.ullTotalPhys <= 32 * GIB))
}

fn next_pressure(was: bool, physical: u64, total_physical: u64, commit: u64, total_commit: u64) -> bool {
    let enter_phys = (total_physical * 20 / 100).clamp(3 * GIB, 8 * GIB);
    let clear_phys = (total_physical * 28 / 100).clamp(5 * GIB, 12 * GIB);
    let enter_commit = (total_commit * 15 / 100).clamp(4 * GIB, 10 * GIB);
    let clear_commit = (total_commit * 22 / 100).clamp(6 * GIB, 14 * GIB);
    if was {
        physical < clear_phys || commit < clear_commit
    } else {
        physical <= enter_phys || commit <= enter_commit
    }
}

/// Proactively move cold process pages to the OS standby list / pagefile when
/// free physical RAM drops below 15% of total physical RAM (clamped 1.5–4 GiB)
/// while OS commit still has >= 4 GiB free. Keeps pinned WDDM/D3D12 upload &
/// shared-buffer allocations from starving on 16 GiB hosts with large pagefiles
/// without invalidating any GPU virtual addresses. Rate-limited to once / 5 s.
pub(crate) fn trim_working_set_if_low_phys() {
    static NEXT_TRIM_MS: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::coarse_ms();
    let next = NEXT_TRIM_MS.load(Ordering::Relaxed);
    if now < next {
        return;
    }
    let Some(status) = memory_status() else { return };
    let low_phys = (status.ullTotalPhys * 15 / 100).clamp(1536 * MIB, 4 * GIB);
    if status.ullAvailPhys >= low_phys || status.ullAvailPageFile < 4 * GIB {
        return;
    }
    if NEXT_TRIM_MS
        .compare_exchange(next, now.saturating_add(5_000), Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: trims only the current process's CPU working set (non-destructive;
    // moves cold pages to standby/pagefile without unmapping any address).
    let ok = unsafe { K32EmptyWorkingSet(GetCurrentProcess()) } != 0;
    if ok && let Some(after) = memory_status() {
        tracing::info!(
            before_avail_phys_mib = status.ullAvailPhys >> 20,
            after_avail_phys_mib = after.ullAvailPhys >> 20,
            avail_commit_mib = after.ullAvailPageFile >> 20,
            "trimmed process working set to preserve physical RAM for WDDM"
        );
    }
}

/// Called by the once-per-second submission sweep. A failed sample keeps the last good state.
pub(crate) fn refresh() {
    let Some(status) = memory_status() else { return };
    let (physical, total_physical) = (status.ullAvailPhys, status.ullTotalPhys);
    let (commit, total_commit) = (status.ullAvailPageFile, status.ullTotalPageFile);
    AVAILABLE_COMMIT.store(commit, Ordering::Relaxed);
    TOTAL_COMMIT.store(total_commit, Ordering::Relaxed);
    HEADROOM.store(physical.min(commit), Ordering::Relaxed);
    let was = pressured();
    let pressure = next_pressure(was, physical, total_physical, commit, total_commit);
    if pressure != was {
        PRESSURED.store(pressure, Ordering::Relaxed);
        if pressure {
            tracing::warn!(
                pid = std::process::id(),
                frame = crate::frame::current(),
                physical_free_mib = physical >> 20,
                available_commit_mib = commit >> 20,
                buffer_mirror_span_mib = crate::shadow::live_span_bytes() >> 20,
                texture_staging_mib = crate::texture::live_staging_bytes() >> 20,
                spare_scratch_mib = crate::host::ALIVE[4].load(Ordering::Relaxed) >> 20,
                game_filled_gpu_texture_mib = crate::resource::KINDS[1].load(Ordering::Relaxed) >> 20,
                "host memory pressure: limiting texture prefetch and idle upload storage"
            );
        } else {
            tracing::info!(physical_free_mib = physical >> 20, available_commit_mib = commit >> 20, "host memory pressure cleared");
        }
    }
}

pub(crate) fn headroom() -> Option<u64> {
    let bytes = HEADROOM.load(Ordering::Relaxed);
    (bytes != u64::MAX).then_some(bytes)
}

pub(crate) fn pressured() -> bool {
    PRESSURED.load(Ordering::Relaxed)
}

fn next_shared_vram_state(was_pressured: bool, shared_budget: u64, shared_used: u64) -> (bool, bool) {
    if shared_budget == 0 {
        return (false, false);
    }
    let lhs = u128::from(shared_used) * 100;
    let b = u128::from(shared_budget);
    let pressured = if was_pressured { lhs >= b * 70 } else { lhs >= b * 78 };
    let critical = lhs >= b * 86;
    (pressured, critical)
}

/// Tracks Windows WDDM Shared GPU Memory (`DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL`),
/// which Windows caps at ~50% of physical RAM independently of pagefile size.
pub(crate) fn update_video_memory(memory: Option<[u64; 4]>) {
    let Some([_, _, shared_budget, shared_used]) = memory else { return };
    let was = SHARED_VRAM_PRESSURED.load(Ordering::Relaxed);
    let (pressured, critical) = next_shared_vram_state(was, shared_budget, shared_used);
    SHARED_VRAM_CRITICAL.store(critical, Ordering::Relaxed);
    if pressured != was {
        SHARED_VRAM_PRESSURED.store(pressured, Ordering::Relaxed);
        if pressured {
            tracing::warn!(
                shared_vram_used_mib = shared_used >> 20,
                shared_vram_budget_mib = shared_budget >> 20,
                critical,
                "WDDM shared GPU memory pressure: throttling upload growth and sweeping idle buffers"
            );
        } else {
            tracing::info!(
                shared_vram_used_mib = shared_used >> 20,
                shared_vram_budget_mib = shared_budget >> 20,
                "WDDM shared GPU memory pressure cleared"
            );
        }
    }
}

pub(crate) fn shared_vram_pressured() -> bool {
    SHARED_VRAM_PRESSURED.load(Ordering::Relaxed)
}

pub(crate) fn shared_vram_critical() -> bool {
    SHARED_VRAM_CRITICAL.load(Ordering::Relaxed)
}

/// True when OS commit headroom is critically low (< 7% of total commit, min
/// 2 GiB) or an allocation just failed with `E_OUTOFMEMORY`, requiring
/// emergency throttling.
pub(crate) fn critical_commit() -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return true;
    }
    let (avail, total) = sample_commit_pair(now);
    let floor = (total * 7 / 100).clamp(2 * GIB, 4 * GIB);
    avail < floor
}

/// A soft per-frame admission limit. A single texture can cross it. The
/// queue retains unserved slots so they can be retried on later frames.
pub(crate) fn prefetch_limit(bytes: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    if critical {
        bytes.min(16 << 20)
    } else if pressure || (limited && staging >= GIB) {
        bytes.min(64 << 20)
    } else {
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_and_lookahead_leave_room_for_live_game_allocations() {
        let total = 32 * GIB;
        for (commit, bake, lookahead, growth) in [
            (256 * MIB, false, false, false),
            (900 * MIB, true, false, false),
            (1700 * MIB, true, true, false),
            (2700 * MIB, true, true, true),
        ] {
            assert_eq!(has_upload_reserve(commit, total, true), bake);
            assert_eq!(has_upload_reserve(commit, total, false), lookahead);
            assert_eq!(has_growth_reserve(commit, total, false), growth);
        }
    }

    #[test]
    fn either_constraint_enters_pressure_and_both_must_recover() {
        let total_phys = 16 * GIB;
        let total_commit = 40 * GIB;
        assert!(next_pressure(false, 12 * GIB, total_phys, 5 * GIB, total_commit));
        assert!(next_pressure(false, 3 * GIB, total_phys, 16 * GIB, total_commit));
        assert!(next_pressure(true, 4 * GIB, total_phys, 10 * GIB, total_commit));
        assert!(next_pressure(true, 6 * GIB, total_phys, 7 * GIB, total_commit));
        assert!(!next_pressure(true, 6 * GIB, total_phys, 10 * GIB, total_commit));
        assert!(!next_pressure(false, 6 * GIB, total_phys, 10 * GIB, total_commit));
    }

    #[test]
    fn prefetch_respects_existing_budgets_and_resumes_after_recovery() {
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB - 1), 512 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, false, 2 * GIB), 512 << 20);
        assert_eq!(prefetch_limit(0, true, true, false, 0), 0);
        assert_eq!(prefetch_limit(8 << 20, true, true, false, 0), 8 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, false, false, 0), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, true, false, 0), 16 << 20);
        assert_eq!(prefetch_limit(192 << 20, false, false, false, 0), 192 << 20);
    }

    #[test]
    fn shared_vram_pressure_uses_percentage_hysteresis() {
        let budget = 100 * MIB;
        assert_eq!(next_shared_vram_state(false, budget, 75 * MIB), (false, false));
        assert_eq!(next_shared_vram_state(false, budget, 78 * MIB), (true, false));
        assert_eq!(next_shared_vram_state(true, budget, 72 * MIB), (true, false));
        assert_eq!(next_shared_vram_state(true, budget, 69 * MIB), (false, false));
        assert_eq!(next_shared_vram_state(true, budget, 86 * MIB), (true, true));
    }

    #[cfg(feature = "diagnostics")]
    #[test]
    fn upload_denials_are_counted_per_reason_and_drained_by_the_meter() {
        let pass = UploadDenials::new();
        let staging = UploadDenials::new();
        pass.note(UploadDenial::AllocationCooldown);
        pass.note(UploadDenial::CommitReserve);
        staging.note(UploadDenial::SharedBudget);
        staging.note(UploadDenial::SharedBudget);
        assert_eq!(pass.take(), [1, 0, 1]);
        assert_eq!(staging.take(), [0, 2, 0]);
        assert_eq!(pass.take(), [0; 3]);
        assert_eq!(staging.take(), [0; 3]);
    }
}
