# POC-P3.4: OS-Level Resource Enforcement Verification

## Tujuan

POC-P3.4 menambahkan probe yang hasilnya dapat diamati untuk memeriksa apakah batas resource yang dilaporkan aktif benar-benar memengaruhi worker pada tingkat OS. Pekerjaan ini melanjutkan capability matrix dan fail-closed policy dari POC-P3.3.

Fase ini membedakan tiga jenis bukti:

1. **Setup evidence**: supervisor berhasil mengonfigurasi OS resource control dan melaporkan status `applied`.
2. **Behavioral evidence**: workload yang melampaui quota gagal atau tidak dapat membuat resource tambahan.
3. **Kernel/accounting telemetry**: counter kernel atau OS secara eksplisit menunjukkan event limit/OOM/accounting.

POC-P3.4 menambahkan behavioral probes opt-in. CI reguler hanya memastikan probe dan test code ter-build; CI tidak menjalankan stress test yang mendekati limit.

## Perubahan

### Process-count probe

Sebelumnya, fixture mengembalikan exit code sukses meskipun child process gagal dibuat. Sekarang, jika jumlah child yang berhasil dibuat lebih kecil dari permintaan, fixture:

- Menulis jumlah child dan alasan spawn failure ke stdout.
- Membersihkan child yang sudah berhasil dibuat.
- Keluar dengan exit code `9`.

Ini membuat kegagalan membuat child dapat diamati oleh supervisor sebagai job `Failed`.

### Opt-in memory quota probe

Test `opt_in_memory_quota_exhaustion_is_observable` meminta worker mengalokasikan 1100 MiB, sedangkan konfigurasi default POC membatasi memory per job sebesar 1 GiB.

Jika capability memory berstatus `applied`, test mengharapkan worker berhenti dengan status `Failed`. Jika backend tidak melaporkan memory quota aktif, test tidak membuat klaim enforcement.

### Opt-in process-count quota probe

Test `opt_in_process_count_quota_rejects_excess_children` meminta worker membuat 80 child process, sedangkan default POC membatasi job menjadi 64 proses aktif.

Jika capability process-count berstatus `applied`, test mengharapkan job gagal dan fixture mengembalikan exit code `9`. Jika quota tidak aktif, test tidak mengklaim bahwa batas OS telah dibuktikan.

## Cara menjalankan

Jalankan hanya pada mesin disposable/test host. Test memory dapat meminta lebih dari 1 GiB dan test process-count mencoba membuat hingga 80 child process. Jangan menjalankannya pada mesin produksi atau host yang sedang menjalankan workload penting.

Dari folder `projects/LocalHouse/poc`:

### Linux

```bash
LOCALHOUSE_RUN_RESOURCE_STRESS=1 cargo test --test supervisor opt_in_memory_quota_exhaustion_is_observable -- --exact --nocapture
LOCALHOUSE_RUN_RESOURCE_STRESS=1 cargo test --test supervisor opt_in_process_count_quota_rejects_excess_children -- --exact --nocapture
```

### Windows PowerShell

```powershell
$env:LOCALHOUSE_RUN_RESOURCE_STRESS = "1"
cargo test --test supervisor opt_in_memory_quota_exhaustion_is_observable -- --exact --nocapture
cargo test --test supervisor opt_in_process_count_quota_rejects_excess_children -- --exact --nocapture
Remove-Item Env:LOCALHOUSE_RUN_RESOURCE_STRESS
```

Tanpa environment variable tersebut, kedua test langsung dilewati dan tidak menjalankan stress workload.

## Capability dan bukti yang diharapkan

| Platform | Resource | Probe | Hasil yang diharapkan bila status `applied` |
|---|---|---|---|
| Linux cgroup v2 | Memory | Alokasi 1100 MiB vs 1 GiB | Worker dihentikan oleh memory controller |
| Linux cgroup v2 | Process count | 80 child vs 64 proses | Spawn child tambahan ditolak; fixture keluar code 9 |
| Windows Job Object | Memory | Alokasi 1100 MiB vs 1 GiB | Worker dihentikan ketika job memory limit terlampaui |
| Windows Job Object | Process count | 80 child vs 64 proses | Spawn child tambahan ditolak; fixture keluar code 9 |
| macOS | CPU | RLIMIT_CPU tetap 60 detik | Belum ada exhaustion test otomatis pada fase ini |
| macOS | Memory/process count | Backend tidak menyediakan quota aggregate pada implementasi ini | Tidak dapat diverifikasi sebagai hard quota |

## Keterbatasan bukti

Linux supervisor sekarang membaca `memory.events`, `pids.events`, dan `cpu.stat` setelah worker selesai tetapi sebelum process tree/cgroup ditutup. Nilai disimpan pada `resource_limits.detail` sebagai snapshot diagnostik. Counter yang tidak dapat dibaca ditandai `unavailable`; pembacaan ini belum membuktikan bahwa setiap kenaikan counter disebabkan oleh probe tertentu, sehingga perlu dibandingkan dengan nilai baseline dan hasil probe pada host uji.


- Test memory dan process-count bersifat opt-in dan belum dijalankan oleh CI reguler.
- Test behavioral belum membaca counter kernel Linux seperti `memory.events`, `pids.events`, atau `cpu.stat`.
- Implementasi Windows belum mengambil Job Object accounting seperti peak job memory dan active process count.
- macOS RLIMIT_CPU tetap 60 detik dan belum memiliki konfigurasi limit rendah khusus test. CPU-time limit bukan CPU throughput cap.
- Job status `Failed` saja tidak selalu membuktikan penyebab spesifiknya adalah quota. Pada host stress test, penyebab eksternal lain dapat memengaruhi hasil. Karena itu, hasil harus dibaca bersama capability status dan detail backend.
- Tidak ada klaim bahwa Linux, Windows, dan macOS memiliki enforcement yang setara.

## Status

- [x] Process-count fixture melaporkan quota-rejected spawn sebagai exit code non-zero.
- [x] Opt-in memory quota behavioral test ditambahkan untuk Linux dan Windows.
- [x] Opt-in process-count quota behavioral test ditambahkan untuk Linux dan Windows.
- [x] Test hanya menjalankan stress workload ketika `LOCALHOUSE_RUN_RESOURCE_STRESS=1`.
- [ ] Jalankan opt-in tests pada disposable Linux host dengan delegated cgroup v2.
- [ ] Jalankan opt-in tests pada disposable Windows host yang mendukung nested Job Object.
- [x] Tambahkan pembacaan cgroup v2 counters (`memory.events`, `pids.events`, `cpu.stat`) sebelum cgroup dibersihkan.
- [ ] Jalankan probe pada delegated cgroup v2 dan cocokkan perubahan counter dengan workload.
- [ ] Tambahkan Windows Job Object accounting verification.
- [ ] Tambahkan test RLIMIT_CPU dengan batas CPU-time rendah yang dapat dikonfigurasi.
- [ ] Seluruh platform-specific stress tests selesai.

## Kesimpulan

POC-P3.4 menambahkan behavioral probes untuk dua quota yang benar-benar tersedia pada Linux cgroup v2 dan Windows Job Object. Penambahan test ini belum berarti OS-level enforcement sudah terbukti di semua host: test harus dijalankan secara opt-in pada host yang mendukung backend terkait, lalu dilengkapi dengan kernel/OS accounting telemetry. macOS tetap memiliki cakupan yang lebih sempit karena backend saat ini hanya menerapkan RLIMIT_CPU 60 detik.


## P3.4.2: Windows Job Object Accounting Verification

Windows now queries the supervisor-owned Job Object after the worker wait completes and before process-tree cleanup or Job Object handle release. The snapshot is stored in the structured resource_limits.accounting field and summarized in resource_limits.detail.

Accounting fields captured from the OS:

| Field | Meaning |
|---|---|
| peak_job_memory_bytes | Peak committed memory used by all processes in the Job Object |
| active_processes | Processes still active at snapshot time |
| total_processes | Total processes associated with the Job Object during its lifetime |
| terminated_processes | Processes terminated because of Job Object limit violations |
| page_faults | Total page faults for processes in the job |
| total_user_time_100ns | Aggregate user-mode CPU time in 100-nanosecond units |
| total_kernel_time_100ns | Aggregate kernel-mode CPU time in 100-nanosecond units |

The basic accounting query and extended-limit query are independent. If one query fails, successfully retrieved fields remain available and the failure is recorded in detail. If both fail, accounting remains null; capability setup status is not silently changed.

A Windows-only regular integration test runs a bounded probe (8 MiB, 200 ms CPU burn, two short-lived child processes) and checks that peak job memory, total process count, and user CPU time are reported. This is a telemetry smoke test, not a destructive quota-exhaustion test. The 1 GiB memory and 64-process limit exhaustion tests remain opt-in.

### Status

- [x] Query JOBOBJECT_BASIC_ACCOUNTING_INFORMATION.
- [x] Query JOBOBJECT_EXTENDED_LIMIT_INFORMATION for peak job memory.
- [x] Capture accounting before process-tree cleanup and Job Object handle release.
- [x] Expose the snapshot as backward-compatible structured JSON.
- [x] Add a bounded Windows integration test for accounting values.
- [x] Verify the Windows integration test in GitHub Actions (CI #98: Windows, macOS, and Ubuntu passed; the Windows accounting integration test passed).
- [ ] Run opt-in memory/process-count quota exhaustion probes on a disposable Windows host.

This accounting provides OS-reported usage evidence. It does not by itself prove that each quota caused a particular worker termination; that requires the separate opt-in exhaustion probes and correlated exit/limit evidence.


## P3.4.3: macOS RLIMIT_CPU Telemetry Verification

The macOS worker launch now uses configurable RLIMIT_CPU soft and hard CPU-time limits. Defaults remain 60 seconds for both limits, preserving the previous POC behavior. The policy can set a lower pair for controlled verification; values must satisfy 1 <= soft <= hard <= 86400 seconds.

A dedicated probe installs a SIGXCPU handler in the worker, starts a bounded CPU busy-loop, and exits that loop when the OS delivers the soft-limit signal. The worker then emits a JSON Lines marker with rlimit_cpu_signal: SIGXCPU. The supervisor captures that marker in resource_limits.detail. The integration test uses a 2-second soft limit and 4-second hard limit with a 10-second requested burn, so a passing result demonstrates that the soft-limit signal arrived and was handled before the hard limit.

Important distinctions:
- RLIMIT_CPU measures cumulative CPU time, not elapsed wall-clock time and not CPU percentage/throughput.
- The default 60/60-second budget is unchanged.
- The 2/4-second budget is test-only configuration for the integration probe.
- The SIGXCPU telemetry is a worker-observed OS signal. It is not a kernel accounting counter, and it does not provide aggregate CPU-time usage for every descendant.
- macOS still has no aggregate memory or process-count quota in this backend.

### Status

- [x] Make macOS RLIMIT_CPU soft/hard values configurable while preserving 60/60-second defaults.
- [x] Preserve deserialization of ResourcePolicy JSON created before these fields existed.
- [x] Add a bounded worker probe that handles and reports SIGXCPU.
- [x] Store the observed OS signal in the job resource-limit detail.
- [x] Add a macOS-only integration test using a 2s soft / 4s hard CPU-time budget.
- [x] Verify the macOS integration test in GitHub Actions (CI #101: macOS test passed; all three platform jobs passed).
- [ ] Verify the same signal behavior on a physical macOS host.



## P3.4.4: Cross-Platform Resource Enforcement Evidence & Final Verification

### Cross-platform evidence model

This phase distinguishes OS configuration, workload behavior, and the OS accounting signal that corroborates the behavior. A job marked Failed is not by itself considered quota evidence.

| Platform | Resource | Setup evidence | Behavioral evidence | OS telemetry evidence |
|---|---|---|---|---|
| Linux cgroup v2 | Memory | memory.max reports Applied | 1100 MiB probe fails against 1 GiB | Positive delta in memory.events max, oom, or oom_kill |
| Linux cgroup v2 | Process count | pids.max reports Applied | 80-child probe exits with fixture code 9 | Positive delta in pids.events max |
| Windows Job Object | Memory | JOB_OBJECT_LIMIT_JOB_MEMORY reports Applied | Fallible allocation is rejected; fixture exits with code 11 | PeakJobMemoryUsed approaches the 1 GiB commit limit |
| Windows Job Object | Active processes | JOB_OBJECT_LIMIT_ACTIVE_PROCESS reports Applied | 80-child probe exits with fixture code 9 | Job Object TotalProcesses observes the configured boundary |
| macOS | CPU time | RLIMIT_CPU reports Applied | Worker stops its burn after the soft-limit signal | Worker reports SIGXCPU delivered by the OS |

### Linux baseline-to-final accounting

Linux now captures cgroup counters after configuring the controls but before releasing the worker, then captures them again after the workload and before cgroup cleanup. The structured accounting report stores non-negative deltas for:

- memory.events max, oom, and oom_kill
- pids.events max
- cpu.stat usage_usec

If the cgroup directory or a counter is unavailable, the corresponding delta stays null. A null value is not interpreted as zero or as evidence of successful enforcement. Parser and delta behavior are covered by deterministic unit tests.

The Linux kernel documentation defines memory.events max/oom/oom_kill as memory-limit/OOM event counters and pids.events max as attempts that hit pids.max. These provide stronger evidence than a worker exit status alone.

### Windows disposable-runner stress verification

The GitHub Actions workflow now has dedicated Linux and Windows hosted-runner jobs. Both are disposable VMs, and the Linux tests use Strict enforcement requirements so an unavailable delegated cgroup prevents worker release rather than running an uncontrolled memory/process workload. Hosted-runner results must still be read for an explicit SKIP message before being counted as platform evidence. Each test runs independently with LOCALHOUSE_RUN_RESOURCE_STRESS=1:

- Memory: request 1100 MiB against the 1 GiB Job Object limit; require the worker's fallible allocation to be rejected (fixture exit code 11) and PeakJobMemoryUsed to approach the configured limit. A memory commit cap can reject allocations without incrementing TotalTerminatedProcesses.
- Active processes: request 80 children against the 64-process limit; require fixture exit code 9 and Job Object accounting to observe the process boundary.

If Windows cannot apply the requested Job Object quota, the opt-in tests fail rather than silently passing without evidence. The combined multi-resource probe remains excluded from this CI job.

Microsoft documents TotalTerminatedProcesses as processes terminated because of a limit violation and TotalProcesses as the total number associated with the Job Object during its lifetime. The tests use these counters only for their documented purpose.

### Final verification status

- [x] Linux cgroup counter baseline and final snapshots are compared.
- [x] Linux memory/pids/cpu counter deltas are exposed as structured job accounting.
- [x] Linux counter parser and monotonic delta behavior have unit tests.
- [x] Opt-in Linux memory and process tests require matching cgroup event deltas when controls are available.
- [x] Windows opt-in quota tests fail closed when Job Object controls are not applied.
- [x] Windows hosted-runner stress job added for memory and active-process quotas.
- [x] macOS SIGXCPU evidence is exercised in the regular macOS CI matrix.
- [x] Verify the Windows hosted-runner stress job in GitHub Actions (CI #108: memory allocation rejected with exit code 11 and PeakJobMemoryUsed evidence; active-process probe rejected excess children with exit code 9 and Job Object process accounting).
- [x] Run Linux memory/pids evidence checks on a disposable GitHub-hosted runner without delegated cgroup v2; both tests correctly reported SKIP and Strict mode kept the worker gated.
- [x] Verify macOS SIGXCPU behavior in the macOS GitHub Actions runner (CI #108 matrix passed).
- [ ] Verify Linux memory/pids event deltas on a disposable host with delegated cgroup v2.
- [ ] Verify macOS SIGXCPU behavior on a physical macOS host.

### CI #108 result

| Job | Result | Interpretation |
|---|---|---|
| Ubuntu matrix | Clippy and tests passed | Linux parser/delta unit tests passed |
| macOS matrix | Clippy and tests passed | 2s/4s RLIMIT_CPU test observed SIGXCPU |
| Windows matrix | Clippy and tests passed | Windows Job Object accounting smoke test passed |
| Linux cgroup stress | Both tests skipped safely | Runner has no delegated cgroup v2; no quota-exhaustion workload was released |
| Windows Job Object stress | Both tests passed | Memory and active-process quota evidence captured |

P3.4 is complete as a cross-platform verification implementation, and Windows quota exhaustion evidence plus macOS CPU-time signal evidence are verified on hosted OS runners. Linux cgroup enforcement is instrumented and safely gated, but a delegated-cgroup host is still required to prove the actual memory/pids event deltas. It must not be described as full three-OS exhaustion proof until that Linux host-specific check has been run.
