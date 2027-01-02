# POC-P3.3: Fail-Closed Resource Enforcement & Capability Matrix

## Tujuan

Menambahkan kebijakan enforcement yang dapat menahan worker sebelum workload dimulai apabila resource limit yang diwajibkan tidak berhasil diterapkan. Perubahan ini mempertahankan perilaku BestEffort sebagai default agar pemanggil POC yang sudah ada tetap kompatibel.

## Perubahan implementasi

### Enforcement mode

Supervisor menyediakan dua mode:

- `BestEffort`: mode default. Mempertahankan perilaku sebelumnya, yaitu worker tetap dilepas setelah konfigurasi resource dicoba dan capability report dicatat.
- `Strict`: worker hanya dilepas apabila setiap resource yang diminta secara eksplisit berstatus `applied`.

Konfigurasi dilakukan melalui builder:

```rust
let supervisor = ProcessSupervisor::new(worker_path, 2, 8, timeout)
    .with_resource_enforcement(
        ResourceEnforcementMode::Strict,
        ResourceRequirements::cpu_only(),
    );
```

`ResourceRequirements::all()` mewajibkan memory, CPU, dan process-count. `ResourceRequirements::cpu_only()` hanya mewajibkan CPU. `ResourceRequirements::none()` tersedia untuk representasi konfigurasi, tetapi Strict menolak konfigurasi kosong karena tidak memberikan batas wajib apa pun.

### Worker start gate

Urutan kontrol:

1. Spawn worker dan tempatkan pada process-tree containment.
2. Worker menunggu release byte pada stdin.
3. Supervisor memasang resource controls native dan membangun laporan capability.
4. Supervisor mengevaluasi setiap resource yang diwajibkan.
5. BestEffort melanjutkan seperti perilaku sebelumnya.
6. Strict mengirim release byte `R` hanya jika seluruh requirement berstatus `applied`.
7. Jika ada requirement yang tidak terpenuhi, supervisor tidak mengirim release byte, menutup process tree, dan menandai job `Failed`.

Jika penutupan process tree gagal, pesan job mencatat kegagalan cleanup tersebut. Worker tidak dilepas sebagai kompensasi.

### Status capability per resource

`ResourceLimitInfo` kini melaporkan status terpisah:

- `applied`: resource limit aktif untuk worker.
- `unavailable`: backend atau fasilitas host yang diperlukan tidak tersedia.
- `failed`: upaya konfigurasi resource gagal.
- `not_supported`: backend platform ini tidak menyediakan resource limit tersebut.
- `not_requested`: status cadangan untuk resource yang tidak diminta oleh konfigurasi berikutnya.

Field boolean `applied` dipertahankan untuk kompatibilitas. Nilai tersebut tetap merupakan ringkasan perilaku backend lama, bukan klaim bahwa semua jenis resource didukung pada setiap OS. Contohnya, macOS melaporkan `applied=true` ketika RLIMIT_CPU aktif meskipun memory dan process-count berstatus `not_supported`.

## Capability matrix

| Platform | Memory | CPU | Process count | Makna untuk Strict |
|---|---|---|---|---|
| Linux dengan delegated cgroup v2 | `applied` jika `memory.max` berhasil ditulis | `applied` jika `cpu.max` berhasil ditulis | `applied` jika `pids.max` berhasil ditulis | Requirement hanya lolos untuk controller yang benar-benar berhasil |
| Linux tanpa delegated cgroup v2 | `unavailable` | `unavailable` | `unavailable` | Requirement yang diminta ditolak |
| Windows Job Object | `applied` setelah Job Object berhasil dikonfigurasi dan worker berhasil di-assign | `applied` setelah CPU hard cap dan assignment berhasil | `applied` setelah active-process limit dan assignment berhasil | Setup/assignment gagal berarti worker ditolak untuk requirement yang diminta |
| macOS | `not_supported` | `applied` untuk RLIMIT_CPU cumulative CPU-time budget | `not_supported` | CPU-only dapat diterima; memory atau process-count wajib ditolak |

Catatan platform:

- Linux cgroup v2 memerlukan delegated cgroup dan permission untuk menulis controller.
- Windows Job Object dapat gagal ketika host membatasi nested Job Object. Status tidak dilaporkan aktif sebelum assignment worker berhasil.
- macOS RLIMIT_CPU adalah batas total CPU-time kumulatif, bukan CPU throughput atau persentase CPU. Backend ini belum menyediakan aggregate memory dan process-count quota.
- Process-tree containment bukan security sandbox lengkap. Filesystem, network, credential, syscall, dan user identity tetap berada di luar cakupan fase ini.

## Pengujian

### Ditambahkan

- Unit test memastikan BestEffort tetap melepas worker meskipun capability tidak tersedia.
- Unit test memastikan Strict menolak memory, CPU, atau process-count secara independen ketika statusnya bukan `applied`.
- Unit test memastikan kombinasi capability parsial ditolak jika salah satu requirement wajib gagal.
- Unit test memastikan Strict dapat menerima CPU-only ketika CPU aktif walaupun memory dan process-count tidak didukung.
- Unit test memastikan Strict menolak requirement kosong.
- Integration test macOS memastikan memory requirement yang tidak didukung berakhir `Failed`, progress tetap nol, dan worker workload tidak dimulai.
- Integration test macOS memastikan CPU-only requirement dapat menyelesaikan worker ketika RLIMIT_CPU berhasil dipasang.
- Test regresi sebelumnya tetap dijalankan melalui CI reguler.

### Verifikasi yang belum dilakukan

- Belum ada bukti telemetry kernel Linux seperti `memory.events`, `pids.events`, dan `cpu.stat`.
- Belum ada Job Object accounting Windows untuk membuktikan terminasi akibat pelanggaran resource.
- Belum ada stress test macOS dengan batas RLIMIT_CPU rendah yang dapat dikonfigurasi khusus untuk membuktikan terminasi.
- Belum ada equivalence claim bahwa ketiga OS menegakkan resource limit yang sama.

## Status

Format audit workflow saat ini masih non-blocking. Status sukses pada step format audit tidak membuktikan bahwa `cargo fmt --all -- --check` bersih. Normalisasi dan penegakan format sebagai gate wajib masih perlu dilakukan terpisah.


- [x] BestEffort tetap menjadi default.
- [x] Strict mode tersedia melalui builder API.
- [x] Requirement memory, CPU, dan process-count dapat dipilih secara eksplisit.
- [x] Capability status dicatat per resource.
- [x] Strict menahan worker jika requirement tidak aktif.
- [x] Process tree ditutup ketika release ditolak.
- [x] Unit test mencakup kondisi applied, unavailable, failed, not-supported, parsial, dan requirement kosong.
- [x] Integration test platform-specific ditambahkan untuk macOS.
- [ ] Verifikasi telemetry OS-level dan stress exhaustion nyata (dilanjutkan pada POC-P3.4).
- [x] CI run [#88](https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53232053257) lulus pada Ubuntu, Windows, dan macOS (Clippy serta Tests), termasuk validasi penutupan kanal release pada Strict rejection.

## Kesimpulan

POC-P3.3 menambahkan fail-closed decision pada worker start gate dan capability status per resource. Keberhasilan unit/integration test membuktikan kebijakan supervisor dan alur release, tetapi tidak menggantikan pembuktian enforcement kernel/OS. Bukti telemetry dan resource exhaustion lintas platform tetap menjadi tujuan POC-P3.4.
