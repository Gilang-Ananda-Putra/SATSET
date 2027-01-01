# POC-P2 — Cross-platform Process Tree Supervisor

## Tujuan

Membuktikan bahwa LocalHouse dapat menghentikan worker beserta descendant process-nya saat:
- Pengguna membatalkan job.
- Job melewati timeout.
- Proses utama selesai secara normal tetapi helper process masih hidup.

POC ini tidak memberikan akses shell bebas. HTTP API hanya dapat menjalankan executable fixture yang telah ditetapkan.

## Pemilihan library

Menggunakan **child-tree 0.2.7** dengan fitur Tokio, dipin secara exact pada Cargo.toml.

Library dipilih daripada mengimplementasikan API Win32 dan Unix process control sendiri. Ini mengurangi kode unsafe yang perlu dipelihara, tetapi tidak menghilangkan kebutuhan mengaudit jaminan backend pada setiap OS.

Sumber:
- https://github.com/fujimogn/child-tree/tree/v0.2.7
- https://github.com/fujimogn/child-tree/blob/v0.2.7/docs/reference.md
- https://docs.rs/child-tree/0.2.7/child_tree/tokio/

## Desain

```text
Axum API
   |
   v
ProcessSupervisor
   |
   +-- bounded outstanding jobs
   +-- semaphore concurrency
   +-- cancellation signal
   +-- timeout
   |
   v
child_tree::tokio::spawn
   |
   +-- root child
   +-- OS containment guard
   |
   +-- stdout progress reader
   +-- stderr drain
   |
   v
wait root / cancellation / timeout
   |
   v
Tree::close(root)
   |
   +-- kill remaining descendants
   +-- wait for tree to settle
   +-- reap root
   |
   v
Terminal JobStatus
```

Aturan yang harus dipertahankan:
1. Process tree guard disimpan sampai terminal cleanup.
2. wait_timeout hanya menunggu leader, bukan seluruh tree.
3. Setelah leader exit, supervisor tetap memanggil close.
4. Setelah cancellation, future wait boleh dibatalkan, tetapi tree guard tetap dimiliki task supervisor dan harus ditutup.
5. Status job tidak boleh terminal sebelum cleanup selesai.
6. Cleanup yang gagal menghasilkan status Failed, bukan klaim bahwa tree sudah berhenti.

## Perbedaan jaminan per OS

| OS | Backend aktual | Jaminan |
|---|---|---|
| Windows | Job Object | Descendants masuk Job Object; kill-on-close |
| Linux dengan cgroup delegation | cgroup v2 | Lebih kuat; ada early-spawn race dan batas jika proses boleh memindahkan dirinya keluar cgroup |
| Linux tanpa delegation | process group | Descendant yang membuat session/process group baru dapat lolos |
| macOS | process group | Descendant yang membuat session/process group baru dapat lolos |

Job record menyimpan:
- backend yang dipilih.
- jenis escape yang masih mungkin.
- perilaku jika owner crash.
- alasan fallback Linux.

**Penting:** process supervisor bukan sandbox. Engine tetap harus dijalankan dengan hak minimal, argumen yang divalidasi, folder kerja yang dibatasi, dan resource limit tersendiri.

## Fixture dan tes integrasi

Worker fixture dapat:
- Menjalankan tugas progres normal.
- Memulai grandchild yang menunggu lalu menulis marker file.
- Menjaga parent tetap aktif atau membiarkannya selesai lebih dahulu.

Tes P2:
1. Cancellation: tunggu pesan readiness grandchild, cancel job, lalu pastikan marker tidak muncul.
2. Timeout: tunggu readiness grandchild, biarkan timeout terjadi, lalu pastikan marker tidak muncul.
3. Normal parent exit: parent selesai ketika grandchild masih aktif; supervisor harus menutup tree dan marker tidak boleh muncul.
4. Existing tests: progress, normal completion, queue capacity, timeout, invalid input.

## Batasan saat ini

- Tidak ada CPU/RAM/I/O limits.
- Tidak ada crash recovery process tree lengkap pada Unix.
- Linux delegated cgroup memerlukan setup host/systemd.
- Process group fallback tidak dapat mencegah deliberate escape.
- Cancellation saat task supervisor sendiri di-abort memerlukan drop guard/panic-safe cleanup test tambahan.
- Belum ada hasil benchmark.
- Build dan integration test wajib lulus pada tiga runner sebelum POC dinyatakan verified.

## Perintah verifikasi

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

GitHub Actions berjalan pada Ubuntu, Windows, dan macOS. Jika format check non-blocking, status tersebut harus tetap dilaporkan sebagai pekerjaan perapian terbuka, bukan dianggap lulus.

## Status

Source POC-P2 telah dikirim ke repository SATSET. Status compilation, Clippy, dan integration tests menunggu hasil GitHub Actions. Jangan gunakan istilah PASS sebelum matrix CI selesai.
