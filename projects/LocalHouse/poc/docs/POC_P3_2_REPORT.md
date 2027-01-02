# POC-P3.2: Resource Exhaustion & Enforcement Verification

## Tujuan

Menambahkan fixture dan pengujian untuk memeriksa perilaku worker ketika diberi beban memori, CPU, dan jumlah proses. Fase ini membedakan keberhasilan menjalankan probe dari bukti bahwa OS benar-benar menegakkan kuota.

## Perubahan implementasi

### Worker fixture

Worker menerima tiga argumen probe tambahan:

- `--memory-mib N`: mengalokasikan memori dalam blok 1 MiB dan menyentuh setiap halaman 4 KiB agar alokasi benar-benar digunakan.
- `--cpu-burn-ms N`: menjalankan loop CPU dengan durasi terbatas.
- `--child-probe-count N`: mencoba membuat sejumlah child process, melaporkan jumlah yang berhasil, lalu membersihkan child yang dibuat.

Batas keselamatan fixture: 4096 MiB, 10000 ms CPU, dan 256 child process. Batas ini adalah pagar fixture, bukan batas keamanan OS.

### Supervisor API

Ditambahkan `submit_resource_probe(memory_mib, cpu_burn_ms, child_probe_count)`. API ini hanya untuk POC dan menolak nilai di luar pagar fixture.

### Tests

- `bounded_resource_probe_completes_without_exceeding_safe_fixture_limits`: probe ringan 8 MiB, 100 ms CPU, dan 2 child process.
- `opt_in_resource_exhaustion_probe_reports_enforcement_capability`: probe berat 1200 MiB, 2500 ms CPU, dan 80 child process. Test hanya aktif ketika `LOCALHOUSE_RUN_RESOURCE_STRESS=1`.

Contoh menjalankan test opt-in:

```powershell
$env:LOCALHOUSE_RUN_RESOURCE_STRESS = "1"
cargo test --test supervisor opt_in_resource_exhaustion_probe_reports_enforcement_capability -- --exact --nocapture
```

Jalankan hanya pada mesin disposable yang memiliki RAM dan kapasitas proses memadai. Probe memori dapat memicu penghentian proses oleh OS jika kuota keras tersedia.

## Interpretasi dan batas bukti

**Test ringan bukan bukti enforcement.** Test opt-in juga belum otomatis membuktikan bahwa worker dibatasi tepat pada nilai kuota. Status terminal dan capability report harus diperiksa bersama bukti OS, misalnya counter cgroup v2 (memory.events, pids.events, cpu.stat) atau status/job accounting Windows. Exit non-zero saja tidak cukup untuk menyimpulkan kuota yang mana yang bekerja.

| Platform | Mekanisme P3.1 | Yang dapat diverifikasi | Batas saat ini |
|---|---|---|---|
| Linux | cgroup v2 | File kontrol dan, pada host terdelegasi, counter kernel | Tanpa cgroup terdelegasi, fallback process group bukan hard quota |
| Windows | Job Object | Konfigurasi Job Object dan hasil proses pada host yang mengizinkan nested job | Host Job Object dapat menolak assignment; butuh pengukuran Job accounting untuk bukti kuota |
| macOS | RLIMIT_CPU | Batas kumulatif CPU-time | Bukan CPU throughput cap; tidak ada aggregate memory/pids quota pada backend ini |

## Status POC-P3.2

- [x] Menambahkan fixture probe memori, CPU, dan process fan-out dengan batas parameter.
- [x] Menambahkan API supervisor untuk menjalankan probe.
- [x] Menambahkan test beban ringan untuk CI reguler.
- [x] Menambahkan test beban berat opt-in.
- [ ] Membuktikan memory, CPU, dan PID enforcement dengan counter/telemetry OS pada Linux.
- [ ] Membuktikan Job Object enforcement pada Windows runner/host yang mendukung nested jobs.
- [ ] Membuktikan batas RLIMIT_CPU pada macOS menggunakan child fixture dengan limit uji yang dapat dikonfigurasi.
- [x] Strict mode yang menolak worker release bila hard limits wajib tidak aktif ditambahkan pada tindak lanjut POC-P3.3.

**Kesimpulan:** P3.2 menyediakan harness untuk resource probes dan capability reporting. Strict mode kemudian ditambahkan pada [POC-P3.3](POC_P3_3_REPORT.md). Fase ini tetap belum menjadi bukti lengkap bahwa seluruh kuota resource ditegakkan di ketiga OS. Verifikasi kernel/OS nyata masih menjadi pekerjaan lanjutan pada POC-P3.4.
