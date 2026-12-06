# PRD: OneBridge — satu binary, satu dashboard untuk semua bridge AI

Status: disetujui owner, belum mulai implementasi · Tanggal: 2026-12-06 · Repo: `badrylabs/onebridge` (private) · Folder kerja: `bridge/OneBrige` · Sumber pembanding: `bridge/remake-to-one-bridge/`

Isi: 1 Masalah · 2 Tujuan · 3 Bukan tujuan · 4 Pengguna · 5 Arsitektur · 6 API · 7 Dashboard · 8 Data dan keamanan · 9 Migrasi · 10 Tahapan · 11 Risiko · 12 Metrik · 13 Keputusan

## 1. Masalah

Sekarang ada enam proyek terpisah, empat bahasa, enam folder state, dan beberapa proses yang harus dijaga:

| Proyek | Bahasa | Fungsi | Port / proses saat ini | State |
|---|---|---|---|---|
| `freecode-bridge` (milik owner) | Go, stdlib, ~5,8k baris | Akun freecode.sh → OpenAI API. OAuth device code + DPoP ES256, terjemah OpenAI ⇄ Anthropic Messages | `:8788`, di Mac (IP bbserver diblok upstream; dipakai lewat SSH reverse tunnel) | `~/.freecode-bridge` |
| `freepi-bridge` (ihsan-ramadhan, GPL-3.0) | Rust, ~4,4k baris | Akun FreePi → OpenAI API. Lapor impresi iklan otomatis, antre 1 request per akun, reset session slot, fallback `model_at_capacity` | `:8787` (Mac), `:8787` + `:8790` (bbserver, 2 akun = 2 service) | `~/.freepi-bridge` |
| `gemini-stealth-bridge` / `gsb` (azrinaldi, MIT) | Go, ~58k baris | Gemini Web (cookie) → Chat Completions, Responses, gambar, video, MCP `web_search`. Pool multi-akun, kuota 5 jam/mingguan, failover, Web UI `/ui` | `:20133`, bbserver | `~/.gemini-stealth-bridge` |
| `dsh-our-free-model` / OFM (Ebony-Vinyl, MIT) | JavaScript | Plugin dsh + mode standalone: free lane OpenCode tanpa login, Kilo free pool, combo/fallback chain, gateway 3 protokol, dashboard token & kecepatan | `:18900`, bbserver (`ofm.service`) | `~/.our-free-model` |
| `CommandCode-Bridge` (Agoy, MIT) | Go, plugin `c-shared` untuk CLIProxyAPI | Akun Command Code (API key `user_…`, plan owner: **Go**) → OpenAI API. Terjemah request ke `alpha/generate`, stream NDJSON → SSE, prioritas per plan, pilihan model + alias per akun | Dimuat oleh CLIProxyAPI, bukan proses sendiri | Auth file CPA `commandcode-bridge-<fingerprint>.json` |
| `agy-profiler` / `agyp` (milik owner) | TypeScript, ~5k baris, 100 tes | Bukan bridge: multi-akun untuk CLI `agy`, profil di keyring, kuota lewat `agy usage --json`, auto-switch dengan reserve 5% per grup label | CLI, di Mac | `~/.agy-profiler` |

Akibatnya: tiap bridge punya CLI, config, log, dan UI sendiri. Cek kesehatan, kuota, dan error harus buka banyak tempat. 9router-go menyimpan banyak provider node yang masing-masing menunjuk port berbeda.

## 2. Tujuan

1. **Satu binary** `onebridge` (Rust, satu file, tanpa runtime lain) yang menggantikan freecode-bridge, freepi-bridge, gsb, CommandCode-Bridge, bagian OFM yang dipakai, dan `agyp`.
2. **Lebih cepat dan lebih ringan dari bridge aslinya.** Overhead proxy terhadap TTFT di bawah 5 ms p95, token/s sama dengan upstream (proxy tidak boleh menahan stream), RAM idle kecil. Dasar pemilihan Rust: benchmark 2026-12-06 (ADR 0001).
3. **Satu dashboard** web yang tertanam di binary itu, untuk semua provider, akun, kuota, model, log, dan pemakaian, termasuk akun agy.
4. **Satu port, satu API key, satu folder state, satu systemd unit** per mesin.
5. **Klien lama tidak perlu diubah** saat pindah: model id yang sekarang dipakai omp dan 9router (`gsb/...`, `freepi/...`) tetap jalan.
6. **Kode yang rapi dan mudah dirawat**: tiap provider adalah crate sendiri di balik satu trait, sehingga menambah, memperbaiki, atau mematikan satu provider tidak menyentuh yang lain. Batas antar modul dijaga oleh compiler, bukan oleh disiplin.

## 3. Bukan tujuan

- **Menyalin kode sumber bridge lama.** Yang diambil hanya cara kerjanya: endpoint, header, alur auth, format stream, kode error, dan quirk upstream. Implementasinya ditulis baru untuk OneBridge dan dioptimasi untuk arsitektur ini. Satu pengecualian: `agyp` milik owner sendiri, jadi logikanya di-port langsung ke Rust lalu disesuaikan (§5.7).
- Menggantikan **9router-go**. 9router tetap gateway utama; OneBridge adalah *upstream*-nya.
- Mem-port seluruh OFM: 10 account channel (Qoder, TRAE, Cline, dst.), 77 aggregator provider, plugin center, EAC, Magpie, updater bertanda tangan. 9router sudah mengurus key-based provider.
- Tetap menjadi plugin CLIProxyAPI. Command Code menjadi provider biasa di OneBridge; ABI plugin CPA tidak dibawa.
- Multi-user / tenant. Ini alat pribadi owner.
- Menyembunyikan risiko ToS. Lihat §11.

## 4. Pengguna dan skenario utama

Satu pengguna: owner (plus agent omp/agy/Claude yang memanggil API dan MCP-nya).

1. Buka dashboard pagi hari: semua provider hijau/kuning/merah, sisa kuota tiap akun, error 24 jam terakhir. Satu layar.
2. Kuota Gemini akun A habis → request otomatis pindah ke akun B; dashboard menunjukkan kapan A reset.
3. FreePi minta iklan (`403 ads_required`) → OneBridge lapor impresi dan retry otomatis; dashboard mencatat kejadiannya.
4. Login akun baru (Gemini, freecode, FreePi, Command Code, agy) dari dashboard, tanpa SSH ke server.
5. Agent memanggil `http://127.0.0.1:20140/v1` dengan satu key dan memilih model mana saja dari semua provider.
6. Kuota agy aktif tinggal di bawah reserve → `onebridge agy best` (atau alias `agyp best`) pindah ke akun lain di grup label yang sama lalu menjalankan `agy`.

## 5. Arsitektur

### 5.1 Prinsip

| Prinsip | Artinya di OneBridge |
|---|---|
| **Modular monolith sebagai Cargo workspace** | Satu proses, satu binary. Modul = crate di satu workspace. Crate provider tidak bisa mengimpor `store` atau `server` karena tidak ada di `Cargo.toml`-nya; pelanggaran gagal di compile, bukan di review. |
| **Provider adalah modul dalam** | Semua logika upstream (auth, terjemah format, kuota, quirk) tersembunyi di balik satu trait kecil `Provider`. Inti aplikasi tidak tahu apa itu DPoP, cookie Google, iklan FreePi, atau NDJSON Command Code. |
| **Satu format internal** | Semua request masuk diubah ke `ChatRequest` (bentuk OpenAI Chat Completions) dan semua jawaban keluar sebagai stream `ChatEvent`. Responses API, jalur kompatibel, dan MCP memakai format yang sama. |
| **Dibangun dari perilaku, bukan dari kode** | Setiap provider dimulai dari catatan perilaku (`docs/behavior/<provider>.md`): endpoint, header, alur auth, bentuk stream, kode error, batas, quirk. Catatan ini disusun dari kode sumber lama dan rekaman trafik asli yang sudah disensor. Kode lama tidak disalin. |
| **Jalur panas tanpa disk dan tanpa lock global** | Pemilihan akun, kuota, cooldown, RPM, dan concurrency ada di memori. SQLite hanya ditulis di belakang lewat antrean. Satu request tidak pernah menunggu disk. |
| **Dependency dioper, bukan dibuat** | Setiap crate menerima dependency lewat constructor (`Gemini::new(cfg, deps)`). Tidak ada DI container, tidak ada `static` yang bisa diubah selain versi build. |
| **Library sedikit dan teruji** | Lihat §5.3. Library baru masuk hanya dengan alasan tertulis di PR. |

### 5.2 Struktur folder

```
OneBrige/
├── Cargo.toml                    # workspace, profil release (lto = "fat", codegen-units = 1)
├── crates/
│   ├── onebridge/                # binary: CLI (clap) serve, login, import, doctor, accounts, models, keys, agy, version;
│   │                             #   merakit semua crate (app), config, penjadwal jobs, urutan start dan stop
│   ├── ob-core/                  # tipe bersama: ChatRequest, ChatEvent, Usage, Model, ChatError(Kind), Account, Quota;
│   │                             #   trait Provider + trait opsional; trait CredentialSink; http::client() dan redaksi log;
│   │                             #   fitur `testkit`: suite kontrak provider + upstream palsu
│   ├── providers/
│   │   ├── gemini/               # perilaku gsb: cookie, rotasi, parser stream, media, grounding, tool bridge (wreq)
│   │   ├── freecode/             # perilaku freecode-bridge: device code, DPoP ES256, terjemah Anthropic ⇄ OpenAI
│   │   ├── freepi/               # perilaku freepi-bridge: client version, iklan, reset session, fallback capacity
│   │   ├── freelane/             # perilaku OFM free lane: OpenCode, Kilo, probe ketersediaan
│   │   └── commandcode/          # perilaku CommandCode-Bridge: alpha/generate, NDJSON → event, katalog, plan
│   ├── ob-router/                # resolusi model, pemilihan akun, failover, combo chain, gerbang RPM dan concurrency
│   ├── ob-agy/                   # port agyp ke Rust: vault, keyring, usage, best/auto, login terisolasi, drift model
│   ├── ob-store/                 # SQLite (rusqlite): migrasi tertanam, repository, penulis log ber-batch, segel kredensial
│   └── ob-server/                # HTTP (axum): /v1, /p/<provider>/v1, /api/admin, /mcp; auth key; bus event + SSE;
│                                 #   dashboard tertanam (rust-embed)
├── web/                          # sumber dashboard: Vite + React + TanStack Router + TanStack Query + Tailwind
├── deploy/                       # onebridge.service (systemd), dev.onebridge.plist (LaunchAgent)
├── design/                       # onebridge-dashboard.fig (Pairdraw)
├── docs/specs/ · docs/adr/ · docs/behavior/
├── Makefile                      # check, web, build, release
└── rust-toolchain.toml           # versi Rust dikunci
```

### 5.3 Stack

| Kebutuhan | Pilihan | Catatan |
|---|---|---|
| Runtime async | `tokio` (multi-thread) | |
| Server HTTP | `axum` 0.8 di atas `hyper` 1 | `TCP_NODELAY` aktif; SSE ditulis per event tanpa buffer tambahan |
| Client upstream umum | `reqwest` (rustls) | freecode, freepi, freelane, commandcode. Satu client per provider, koneksi dipakai ulang |
| Client dengan sidik jari TLS browser | [`wreq`](https://github.com/0x676e67/wreq) (BoringSSL) | Hanya provider gemini, pengganti `bogdanfinn/tls-client` di gsb |
| JSON | `serde` + `serde_json` | Ganti ke parser SIMD hanya kalau profil menunjukkan JSON jadi bottleneck |
| Penyimpanan | `rusqlite` (fitur `bundled`), mode WAL | Satu thread penulis, pool pembaca kecil |
| Kriptografi | `aes-gcm`, `sha2`, `subtle`, `p256` (DPoP ES256) | Semuanya dari RustCrypto |
| Keyring OS | [`keyring`](https://docs.rs/crate/keyring/3.6.3) (`apple-native`, `sync-secret-service`) | Dipakai `ob-agy` dan kunci master; fallback file 0600 di Linux tanpa D-Bus |
| MCP | [`rmcp`](https://docs.rs/crate/rmcp/3.10.0) (SDK resmi), transport Streamable HTTP | Dipasang sebagai service di router axum |
| Dashboard di binary | `rust-embed` | Fitur cargo `webui` (default on) |
| Log | `tracing` + `tracing-subscriber` (JSON) | Satu `request_id` per request |
| Error | `thiserror` | `ChatError` dengan `Kind` |
| Tipe bersama ke TypeScript | `ts-rs` | Tipe response admin dibangkitkan dari struct Rust |
| CLI | `clap` | |

### 5.4 Peta dependency antar crate

```
onebridge (bin)
   ├── ob-server ──────┐
   ├── ob-agy          │
   ├── ob-router ◄─────┘
   ├── ob-store
   └── providers/* ── semua provider dan ob-router hanya bergantung pada ob-core

  ob-core ← bergantung pada nothing internal
  ob-store, ob-agy, ob-server tidak dikenal oleh provider. Penghubungnya trait di ob-core
  (CredentialSink, EventSink) yang diimplementasikan di onebridge saat merakit.
```

Karena arah ini ada di `Cargo.toml`, tes arsitektur terpisah tidak diperlukan; cukup satu tes `cargo metadata` yang memastikan tidak ada crate provider yang menambah dependency internal selain `ob-core`.

### 5.5 Trait provider

Trait dasar sengaja kecil. Kemampuan tambahan diekspos lewat method yang mengembalikan `Option`, jadi provider tanpa gambar atau login tidak perlu menulis method kosong.

```rust
#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;          // "gemini", "freecode", "freepi", "freelane", "commandcode"
    async fn models(&self, acc: &Account) -> Result<Vec<Model>, ChatError>;
    async fn chat(&self, acc: &Account, req: ChatRequest) -> Result<EventStream, ChatError>;
    async fn quota(&self, acc: &Account) -> Result<Quota, ChatError>;

    // Opsional
    fn responder(&self) -> Option<&dyn Responder> { None }   // gemini native Responses
    fn media(&self) -> Option<&dyn MediaMaker> { None }      // gemini gambar dan video
    fn login(&self) -> Option<&dyn Loginer> { None }         // semua yang punya akun
    fn jobs(&self) -> Vec<JobSpec> { vec![] }                // rotasi cookie, lapor iklan, probe
    fn shared_account(&self) -> Option<Account> { None }     // freelane: tanpa akun
}

pub type EventStream = Pin<Box<dyn Stream<Item = Result<ChatEvent, ChatError>> + Send>>;
```

Kontrak yang wajib dipatuhi setiap provider (dicek oleh `ob_core::testkit::contract`):

| Aturan | Alasan |
|---|---|
| `chat` selalu mengembalikan stream; request non-stream dikumpulkan di `ob-server` | Satu jalur kode untuk stream dan non-stream |
| Urutan event: `Start` → `Delta`/`Reasoning`/`ToolCall`* → `Usage`? → `Done` | Penulis SSE dan agregator bisa dipercaya |
| Event dikirim begitu potongan upstream terbaca, tanpa menunggu baris berikutnya | Token/s klien = token/s upstream |
| Error = `ChatError` dengan `Kind` (Auth, Quota, RateLimit, Capacity, Upstream, BadRequest, Unsupported), `retry_after`, `code` upstream asli | Router memutuskan failover dari `Kind`, API memetakan `Kind` ke status HTTP |
| Provider tidak pernah memilih akun lain sendiri | Failover hanya di router, supaya aturan dan lognya satu tempat |
| Kredensial yang berubah (token refresh, cookie rotate) disimpan lewat `CredentialSink` | Provider tidak tahu tentang SQLite atau enkripsi |
| Stream yang di-drop (klien putus) langsung membatalkan request upstream | Tidak ada kuota terbuang untuk jawaban yang tidak dibaca |

### 5.6 Provider

| Provider | Perilaku yang diambil | Yang dibuat lebih baik di OneBridge |
|---|---|---|
| `gemini` | Cookie `__Secure-1PSID*`, rotasi cookie, parser stream Gemini Web, gambar/video, grounding untuk MCP `web_search`, tool bridge, alias model gsb | Parser stream inkremental (event keluar per potongan, bukan per respons); koneksi `wreq` dihangatkan saat start; kuota dan cooldown di memori |
| `freecode` | Device code OAuth, kunci DPoP ES256 per instalasi, terjemah OpenAI ⇄ Anthropic Messages | Token di-refresh di belakang sebelum kedaluwarsa, bukan saat request; egress per provider (§13.1) |
| `freepi` | Versi klien, lapor impresi iklan saat `403 ads_required`, antre 1 request per akun, `/session/reset` saat 409, fallback `model_at_capacity` | Lapor iklan terjadwal sebelum dibutuhkan; antrean dengan batas waktu yang terlihat di dashboard |
| `freelane` | OpenCode tanpa login dan Kilo free pool dari OFM, probe ketersediaan | Model yang gagal probe disembunyikan dari `/v1/models` sampai pulih |
| `commandcode` | API key `user_…` atau impor `~/.commandcode/auth.json`; `POST https://api.commandcode.ai/alpha/generate` dengan header `x-command-code-version` dan `x-cli-environment`; stream NDJSON (`text-delta`, `reasoning-*`, `tool-input-*`, `tool-call`, `finish-step`, `finish`, `error`) → `ChatEvent`; katalog `GET /provider/v1/models`; pilihan model dan alias per akun; prioritas per plan (Go 7, GOAT 6, Pro 5, Team 4, Max 10x 3, Max 20x 2, Provider 1) | Berjalan sebagai provider biasa, tanpa CLIProxyAPI. Id model boleh berisi `:` sehingga model gratis `stealth/glyph-cluster:free` dan `thinkingmachines/inkling-2-small:free` bisa dipakai (batasan bridge asli dihapus). Usage lengkap selalu tercatat di Logs. |

### 5.7 Modul agy (`ob-agy`)

`agyp` wajib ikut penuh. Logikanya di-port dari TypeScript ke Rust, lalu disesuaikan supaya datanya ada di OneBridge dan tampil di dashboard.

| Fitur agyp | Di OneBridge |
|---|---|
| `adopt`, `login` (jendela Chrome guest terisolasi), `list`, `use`, `run` | `onebridge agy <perintah>`; binary yang dipanggil dengan nama `agyp` (symlink) menjalankan perintah yang sama, jadi kebiasaan lama tetap jalan |
| Profil di keyring OS, entri aktif `-s gemini -a antigravity`, profil tersimpan di service `agy-profiler` | Sama, lewat crate `keyring`; fallback file 0600 di Linux tanpa Secret Service |
| Kuota lewat `agy usage --json` (tidak memanggil API Google langsung); cache 1 mnt aktif / 5 mnt lainnya; `--all` memasang profil sementara lalu mengembalikan | Sama; hasilnya juga masuk `quota_buckets` sehingga tampil di halaman Accounts |
| `best`, `auto`, `autorun`, `use best`: tetap di akun aktif selama skor (bucket terendah di semua grup kuota) di atas reserve; kalau tidak, pindah ke skor tertinggi di grup label yang sama (`PRO-*`, `TRIAL-*`) | Sama persis; ke-100 test case agyp ditulis ulang sebagai tes Rust dan wajib lulus |
| `min` (reserve global, default 5%) | Tetap; juga bisa diubah dari Settings |
| Pengaman proses: tidak menukar kredensial saat `agy` berjalan; fingerprint kredensial; token yang di-refresh ditulis balik saat sesi selesai | Sama |
| `doctor`, deteksi perubahan katalog model | Masuk `onebridge doctor` dan event dashboard |

agy bukan `Provider`: ia tidak melayani `/v1`. Ia mengelola akun untuk CLI `agy` dan tampil di Accounts bersama akun provider lain.

### 5.8 Alur satu request

```
POST /v1/chat/completions  {model:"gemini/gemini-4-hydrogen", stream:true}
 1. ob-server   request id, batas body 8 MiB, tangkap panic per request
 2. auth        key → Principal (scope: pool | group:<g> | account:<id> | admin); key salah → 401
 3. ob-server   decode JSON → ChatRequest; validasi → 400 unsupported_input
 4. ob-router   model id → (provider, model upstream) atau combo:<nama> → daftar langkah
 5. ob-router   kandidat akun dari snapshot di memori: aktif, punya model, kuota belum habis, tidak cooldown,
                di bawah RPM, dalam scope → urut menurut strategi (rotate | lru | fill-first | priority);
                akun pemilik cache percakapan didahulukan
 6. ob-router   ambil slot concurrency akun (antre maks N detik, lalu 429 + Retry-After)
 7. provider    chat(...) → EventStream
 8. ob-router   gagal SEBELUM event pertama dan Kind boleh failover → cooldown bertingkat
                (1m → 5m → 15m → 1h → 6h → 24h), coba akun/langkah berikutnya
                gagal SESUDAH event pertama → kirim error SSE + [DONE], tidak ganti akun
 9. ob-server   tulis tiap event sebagai chunk SSE OpenAI begitu datang; header X-OneBridge-Request-Id,
                -Provider, -Account-Id
10. ob-store    satu baris log (tanpa isi prompt) dikirim ke antrean penulis; event → dashboard live
```

### 5.9 Router

| Fitur | Perilaku |
|---|---|
| Penamaan model | `/v1`: `<provider>/<model>` atau `combo:<nama>`. `/p/<provider>/v1`: id upstream tanpa prefiks. Alias lama gsb (`gsb/`, `google/`, `models/`, `@think=`) tetap diterima di `/p/gemini`. |
| Strategi | `rotate` (default), `lru`, `fill-first` (dari gsb), `priority` (dari Command Code: prioritas tertinggi yang sehat dulu, round-robin di dalam prioritas yang sama). Per provider. |
| Gerbang per akun | RPM (token bucket) dan concurrency (semaphore dengan antrean). Default: gemini 24 RPM / 2 paralel, freepi 1 paralel / antre 30 dtk, freecode 2 paralel, commandcode 4 paralel. |
| Failover | Hanya sebelum token pertama; maksimal 3 akun per request; tidak pernah melewati batas scope key. |
| Combo chain | Urutan model lintas provider (dari OFM). Langkah berikutnya dicoba hanya untuk `Kind` Quota, RateLimit, Capacity, Upstream. |
| Status akun | `active`, `cooling`, `expired`, `paused`, `quarantined`. Berubah → event. |
| Snapshot | Daftar akun dan statusnya dibaca dari snapshot yang di-swap atomik (`arc-swap`); request tidak pernah mengunci daftar akun. |

### 5.10 Tugas latar

Satu penjadwal (task tokio) di dalam proses; tidak perlu message broker.

| Tugas | Interval | Pemilik |
|---|---|---|
| Refresh kuota akun aktif / lainnya | 1 mnt / 5 mnt | router lewat `Provider::quota` |
| Hangatkan koneksi upstream (keep-alive) | 30 dtk saat ada trafik | router |
| Rotasi cookie Google | ikut perilaku gsb | `gemini` |
| Lapor impresi iklan FreePi | 10 mnt (min 30 dtk) | `freepi` |
| Refresh token freecode sebelum kedaluwarsa | sesuai `expires_in` | `freecode` |
| Probe model free lane | 15 mnt | `freelane` |
| Refresh katalog model | 5 mnt | router |
| Cache kuota agy | 1 mnt aktif / 5 mnt lainnya | `ob-agy` |
| Rollup `usage_daily` dan hapus log > retensi | harian 03:00 | `ob-store` |

Setiap tugas punya timeout, jitter ±10%, satu eksekusi per akun pada satu waktu, dan hasilnya dicatat sebagai event. Tugas yang gagal tidak menghentikan tugas lain.

### 5.11 Penyimpanan (SQLite)

Satu file `onebridge.db`, mode WAL, satu thread penulis dan pool pembaca. Migrasi berupa file SQL tertanam, dijalankan berurutan saat start, hanya menambah (expand-then-contract).

| Tabel | Isi utama |
|---|---|
| `accounts` | `id`, `provider`, `name`, `label`, `group_name`, `plan`, `priority`, `disabled`, `status`, `status_reason`, `proxy_url`, `secret` (tersegel), `meta` (JSON), `last_used_at`; unik `(provider, name)` |
| `account_models` | `account_id`, `model`, `alias` (pilihan model per akun, dari Command Code) |
| `quota_buckets` | `account_id`, `bucket` (`5h`, `week`, `credits`, `hour`, `day`), `group`, `remaining`, `total`, `reset_at`, `synthetic`, `fetched_at` |
| `models` | `provider`, `id`, `display`, `context`, `caps` (JSON), `seen_at` |
| `combos` | `name`, `steps` (JSON) |
| `api_keys` | `id`, `name`, `hash` (SHA-256), `scope`, `scope_ref`, `last_used_at`, `revoked_at` |
| `requests` | `id`, `ts`, `key_id`, `model`, `provider`, `account_id`, `status`, `error_code`, `ttft_ms`, `duration_ms`, `tokens_in`, `tokens_out`, `tokens_cached`, `tokens_reasoning`, `failovers`; indeks `ts`, `(provider, ts)` |
| `usage_daily` | rollup per hari × provider × model untuk heatmap dan tren |
| `events` | `ts`, `level`, `kind`, `provider`, `account_id`, `message`, `data` |
| `settings` | setting yang bisa diubah dari dashboard (strategi, RPM, auto-ad, reserve agy, retensi) |

Log request dikirim lewat channel ber-batas ke satu thread penulis yang menulis per batch (maks 1 dtk atau 500 baris per transaksi). Kalau channel penuh, baris dibuang dan dihitung; inference tidak pernah menunggu disk.

### 5.12 Konfigurasi dan siklus hidup

- Urutan prioritas: flag CLI > environment > `~/.onebridge/config.env` > default. Setting runtime dari dashboard disimpan di tabel `settings`.
- Variabel utama: `ONEBRIDGE_HOME`, `ONEBRIDGE_HOST` (default `127.0.0.1`), `ONEBRIDGE_PORT` (`20140`), `ONEBRIDGE_ADMIN_KEY`, `ONEBRIDGE_MASTER_KEY_FILE`, `ONEBRIDGE_PROVIDERS` (provider yang aktif di mesin ini), `ONEBRIDGE_EGRESS_<PROVIDER>` (proxy keluar per provider).
- Start: baca config → ambil lock folder → buka DB + migrasi → muat kunci master → bangun provider yang aktif → hangatkan koneksi → router → jobs → HTTP. Gagal di langkah mana pun = keluar dengan pesan yang menyebut langkahnya.
- Stop (SIGTERM): berhenti menerima request, tunggu stream berjalan maks 30 dtk, hentikan jobs, flush antrean log, tutup DB.
- `onebridge doctor` menjalankan langkah yang sama tanpa membuka port, lalu probe tiap akun dan cek agy.

### 5.13 Build dan rilis

| Perintah | Isi |
|---|---|
| `make web` | `bun install && bun run build` di `web/`, hasil ke `crates/ob-server/webui/dist` |
| `make check` | `cargo fmt --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, `bun run typecheck && bun run lint && bun run test` di `web/` |
| `make build` | `cargo build --release` (LTO penuh, `codegen-units = 1`), satu file `onebridge` |
| `make release` | GitHub Actions dengan runner asli: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin` + checksum. Build Linux dari Mac lewat `cargo-zigbuild` hanya untuk uji cepat |

BoringSSL (dipakai `wreq`) butuh `cmake` dan compiler C/C++ saat build; dicatat di README dan image CI. CI menjalankan `make check` di setiap PR.

### 5.14 Strategi tes

| Lapisan | Cara |
|---|---|
| Provider | Upstream palsu (server axum di tes) yang memutar ulang rekaman trafik asli yang sudah disensor, termasuk fixture NDJSON Command Code dan kasus FreePi (iklan, reset session, capacity, antre 429). |
| Kesetaraan dengan bridge lama | Harness yang mengirim request yang sama ke bridge lama dan ke OneBridge di depan upstream palsu yang sama, lalu membandingkan event yang keluar. Wajib lulus sebelum bridge lama dimatikan. |
| Kontrak provider | `ob_core::testkit::contract(&provider)` untuk setiap provider: urutan event, pemetaan error, pembatalan saat stream di-drop. |
| Router | Provider palsu di memori: failover sebelum/sesudah token pertama, combo, cooldown, scope key, prioritas, antrean concurrency. |
| agy | Ke-100 test case agyp ditulis ulang; keyring dan `agy` dipalsukan. |
| API | Golden test (`insta`) bentuk JSON dan SSE OpenAI, termasuk error envelope. |
| Performa | Benchmark tetap di `benches/`: overhead TTFT, throughput event/dtk, RAM, dengan upstream palsu. Regresi > 20% gagal di CI. |
| Live | Tes dengan akun asli di balik fitur cargo `live`; dijalankan manual, tidak di CI. |
| Dashboard | Vitest untuk logika, Playwright klik semua halaman di ukuran desktop dan HP. |

### 5.15 Pola produksi yang dipakai dan yang tidak

| Dipakai | Alasan |
|---|---|
| Timeout di setiap panggilan upstream, retry terbatas hanya sebelum token pertama | Upstream sering lambat atau 5xx; request yang sudah mengalir tidak boleh diulang |
| Rate limit dan concurrency gate per akun dengan antrean | FreePi 1 request per akun, Gemini dibatasi RPM; mencegah ban |
| Cooldown bertingkat per akun (fungsi circuit breaker) | Akun yang rusak tidak dicoba terus-menerus |
| Enkripsi kredensial di DB, kunci di luar DB | Cookie Google dan token = akses penuh ke akun |
| Semua endpoint diautentikasi; admin terpisah dari API key | Dashboard bisa menghapus akun |
| Log terstruktur `tracing` dengan request id | Satu id menyambungkan header, log, dan baris di halaman Logs |
| Migrasi bergantian dengan service lama + jalur rollback (§9) | Dipakai setiap hari oleh omp dan 9router |

Tidak dipakai: microservices, message broker, CQRS, event sourcing, OpenTelemetry, DI container, Postgres. Satu proses, satu pemilik, volume kecil; SQLite cukup.

### 5.16 Keputusan yang dicatat sebagai ADR

| ADR | Keputusan |
|---|---|
| 0001 | Rust (`tokio` + `axum`), satu binary, modular monolith sebagai Cargo workspace. Dasar: benchmark 2026-12-06 di Mac M4 dengan upstream palsu. Untuk 1 pengguna overhead TTFT Go dan Rust sama-sama ~0,3 ms; untuk 100 pengguna selisihnya masih dalam noise (≤ 2 ms); token/s sama. Rust memakai RAM 3–4× lebih kecil, CPU 20–40% lebih sedikit, dan saat beban berat dengan parse JSON memberi throughput ≈2× dan TTFT p50 ~23 ms vs ~111 ms. |
| 0002 | SQLite (`rusqlite` bundled) sebagai satu-satunya penyimpanan |
| 0003 | Format internal = OpenAI Chat Completions; Responses, Anthropic, dan NDJSON Command Code diterjemahkan di tepi |
| 0004 | Dashboard SPA di-embed; update live lewat SSE, bukan WebSocket |
| 0005 | Semua bridge diimplementasi ulang dari perilaku, bukan dari kode. Pengecualian: agyp milik owner di-port langsung |
| 0006 | `reqwest` (rustls) untuk upstream umum; `wreq` (BoringSSL) hanya untuk provider yang butuh sidik jari TLS browser |

## 6. Permukaan API

| Method | Path | Catatan |
|---|---|---|
| `GET` | `/health`, `/readyz` | Liveness; `readyz` = minimal satu akun sehat per provider yang aktif |
| `GET` | `/v1/models` | Semua model, id berprefiks provider: `gemini/…`, `freecode/…`, `freepi/…`, `free/…`, `commandcode/…`, `combo:…` |
| `POST` | `/v1/chat/completions` | JSON dan SSE, semua provider |
| `POST` | `/v1/responses` | Native untuk gemini; provider lain lewat adapter Responses → Chat |
| `POST` | `/v1/images/generations`, `/v1/videos/generations`; `GET /v1/media/<id>` | Hanya gemini |
| `POST` | `/mcp` | `web_search`, plus `onebridge_status` dan `onebridge_quota` |
| `*` | `/p/<provider>/v1/*` | **Jalur kompatibel**: id model tanpa prefiks, perilaku sama dengan bridge lama. 9router cukup ganti base URL node lama ke sini. |
| `*` | `/api/admin/*` | Dipakai dashboard; loopback atau admin key. `GET /api/admin/stream` = SSE untuk event, status akun, dan live tail log |

Error selalu envelope OpenAI `{"error":{"message","type","code"}}`; kode upstream (`ads_required`, `hourly_ceiling`, `model_at_capacity`, kuota Gemini, error Command Code) diteruskan di `code` dan dicatat di log.

## 7. Dashboard

Satu SPA di `/ui`. Gaya: modern, bersih, sudut membulat, animasi halus, tanpa heading dan subtext yang tidak perlu, versi mobile wajib.

Desain: `design/onebridge-dashboard.fig` (Pairdraw). Page **v2 — Modern** adalah arah yang dipakai: dark mode (`#09090B`, panel `#111113` sudut 22 px), layout bento, angka besar Geist, grafik area halus bergradien dengan tooltip hover, bar kuota bersegmen, aksen lime `#D4FF3A` untuk aksi utama dan item aktif; warna lain hanya untuk status dan identitas provider. Semua tujuh halaman ada dalam versi desktop (1440×1024) dan mobile (390×844):

| Halaman | Desktop | Mobile |
|---|---|---|
| Overview | Grafik request, Needs attention, provider, activity | Kartu ringkas + drawer navigasi terbuka |
| Providers | Kartu per provider (status, statistik, akun siap, setting khusus, endpoint `/p/<provider>/v1`, Test/Configure) + kartu urutan failover | Daftar kartu provider dengan toggle |
| Accounts | Tabel dengan bar kuota dan toolbar bulk mengambang, dialog Add account | Kartu akun dengan bar kuota dan tombol Log in |
| Models | Katalog (konteks, kemampuan, TTFT, status, Test), panel test, editor combo | Daftar model dengan status dan Test |
| Logs | Tabel request live tail + panel detail dengan timeline failover | Daftar request dengan kode status |
| Usage | KPI, heatmap token per hari, porsi per provider, token harian bertumpuk, performa per model | KPI 2×2, heatmap 16 minggu, porsi per provider |
| Settings | API keys, server (bind, port, admin key, master key), egress per provider, retensi, import dari bridge lama, System + `doctor` | API keys, server, retensi |

Sidebar (desktop dan drawer mobile) berbentuk jalur rute, sesuai tema bridge: kartu **live pulse** (req/menit, TTFT, sparkline, endpoint siap salin), menu dikelompokkan Monitor (Overview, Logs, Usage) · Manage (Providers, Accounts, Models) · System (Settings) dengan tiap menu sebagai titik di satu garis dan titik aktif menyala lime, angka kecil di kanan (log per menit, provider sehat, akun bermasalah, jumlah model), **dock upstream** berisi logo tiap provider dengan titik status, dan pilihan host **Mac / bbserver**.

Ikon provider memakai logo asli aplikasinya: Gemini, FreePi, freecode, Antigravity untuk agy, dan gabungan OpenCode + Kilo untuk Free lane. Board **Brand logos** di atas Overview menyimpan logo itu sebagai komponen. Command Code belum ada di desain; ia masuk sebagai provider keenam dengan pola kartu dan baris yang sama. Page **v1 — Light** adalah draf pertama, disimpan untuk pembanding.

| Halaman | Isi |
|---|---|
| **Overview** | Status tiap provider (sehat/terbatas/mati), total request & token hari ini, error rate, akun yang hampir habis kuota, kejadian terakhir (ads dilaporkan, failover, cookie rotate gagal) |
| **Providers** | Kartu per provider: on/off, base URL kompatibel siap salin, model aktif, setting khusus (auto-ad FreePi, strategi pool Gemini, plan dan prioritas Command Code, egress proxy) |
| **Accounts** | Satu tabel untuk semua akun lintas provider termasuk agy: provider, label/grup, plan, status, bar kuota (5 jam & mingguan untuk Gemini/agy, credits untuk FreePi), reset berikutnya, aksi (probe, pause, prioritas ↑↓, rotate, login ulang, pilih model, hapus dengan konfirmasi). Tombol **Tambah akun** dengan alur per provider (device code freecode, cookie/browser Gemini, token FreePi, API key atau impor CLI Command Code, login agy) |
| **Models** | Katalog gabungan, filter per provider/kemampuan, tombol test per model (latency + jawaban), editor combo chain |
| **Logs** | Per request: waktu, klien/key, model, provider, akun, status, TTFT, durasi, token in/out/cached/reasoning, kode error; filter dan detail; live tail |
| **Usage** | Heatmap token per hari, tren token, TTFT dan kecepatan per model, rasio sukses |
| **Settings** | API key klien (buat/rotasi/cabut), admin key, port/bind, retensi log, reserve agy, impor state lama, versi |

Perilaku standar (`app-completeness`): sidebar dengan tombol buka/tutup dan drawer di HP, state loading/kosong/error di tiap halaman, konfirmasi sebelum hapus akun, pencarian/sort/paginasi di tabel akun dan log, tabel Logs tervirtualisasi (TanStack Virtual), keyboard dan fokus dialog benar, judul halaman per route.

Struktur `web/`:

```
web/src/
├── routes/          # TanStack Router, satu file per halaman: overview, providers, accounts, models, logs, usage, settings
├── features/        # per domain: accounts/, providers/, models/, logs/, usage/ (komponen + query + mutation)
├── lib/api.ts       # klien /api/admin yang bertipe; satu tempat untuk auth header dan error
├── lib/stream.ts    # langganan SSE /api/admin/stream → invalidasi query TanStack
├── lib/types/       # dibangkitkan oleh ts-rs dari struct Rust; tidak diedit tangan
└── ui/              # komponen dasar: Button, Pill, QuotaBar, Table, Dialog, Drawer, Chart
```

## 8. Data dan keamanan

- Satu folder `~/.onebridge/` (override `ONEBRIDGE_HOME`): `onebridge.db`, `config.env`, `media/`, `.lock`. Folder 0700, file 0600. Satu daemon per folder.
- Kredensial (cookie Google, token freecode/FreePi, API key Command Code, token agy) disegel AES-256-GCM per baris dengan `account.id` sebagai AAD. Kunci master 32 byte di macOS Keychain (service `onebridge`) atau file 0600 yang ditunjuk `ONEBRIDGE_MASTER_KEY_FILE` (systemd `LoadCredential` di bbserver). Kunci tidak pernah ada di DB.
- Profil agy tetap di keyring OS seperti agyp (bukan di DB), supaya `agy` membaca entri yang sama.
- API key klien disimpan sebagai hash SHA-256, dibandingkan constant-time (`subtle`), ditampilkan penuh sekali saat dibuat.
- Bind default `127.0.0.1`. Bind non-loopback tanpa API key ditolak saat start.
- Admin: loopback bebas; remote wajib admin key → cookie sesi `HttpOnly; SameSite=Strict`; rate limit 5 gagal/60 dtk per IP; tolak `Sec-Fetch-Site: cross-site`.
- Token, cookie, dan key tidak pernah muncul di log, response admin (hanya 4 karakter terakhir), atau dashboard. Lapisan HTTP meredaksi header `Authorization`, `Cookie`, `DPoP` di log.
- Request log menyimpan metadata saja, bukan isi prompt. Retensi default 14 hari.

## 9. Migrasi

1. `onebridge import` membaca `~/.gemini-stealth-bridge/accounts/*.json`, `~/.freecode-bridge/credentials.json` + `installation.json`, token FreePi (`~/.free-pi/agent/credentials.json` atau `FREEPI_TOKEN` dari unit lama), `~/.commandcode/auth.json` dan auth file CPA `commandcode-bridge-*.json` (plan, prioritas, model, alias ikut), profil `~/.agy-profiler`, lalu menulis ke DB. File lama tidak diubah atau dihapus. Import bisa diulang: akun yang sama (provider + nama) diperbarui, tidak digandakan.
2. bbserver: jalankan `onebridge.service` di `:20140` berdampingan dengan service lama. Arahkan node 9router satu per satu ke `/p/<provider>/v1`, tes `/api/models/test`, lalu matikan service lama (`freepi-bridge`, `freepi-bridge-2`, `gemini-stealth-bridge`, `ofm`). Service lama dan foldernya disimpan 14 hari untuk rollback (rollback = arahkan node 9router kembali ke port lama dan start service lama), setelah itu dihapus bersih.
3. Mac: satu `onebridge` via LaunchAgent menggantikan freepi-bridge lokal, freecode-bridge, dan perintah `agyp` (symlink `agyp` → `onebridge`). agyp TypeScript tetap terpasang sampai tes kesetaraan §5.14 lulus.
4. Command Code: setelah provider `commandcode` lulus tes kesetaraan, plugin `commandcode-bridge` dicabut dari CLIProxyAPI.
5. freecode: instance Mac tetap menjadi jalur keluar freecode (egress SOCKS, §13 keputusan 1).

## 10. Tahapan

| Fase | Isi | Crate | Selesai bila | Perkiraan |
|---|---|---|---|---|
| M0 | Skeleton: workspace, config, store + migrasi, segel kredensial, auth, bus event, server, trait Provider + testkit, benchmark dasar, dashboard shell | `onebridge`, `ob-core`, `ob-store`, `ob-server`, `web/` | `/health` jalan, `make check` hijau, dashboard terbuka di desktop dan HP, benchmark overhead < 5 ms p95 | 3–4 hari |
| M1 | Router + provider `freecode`, `freepi`, `commandcode` + jalur `/p/*`; catatan perilaku ketiganya | `ob-router`, `providers/freecode`, `providers/freepi`, `providers/commandcode` | Tes kesetaraan dengan bridge lama lulus; kasus FreePi (ads, reset session, capacity, antre 429) dan fixture NDJSON Command Code lulus; kontrak lulus | 5–7 hari |
| M2 | Provider `gemini` + Responses + media + MCP | `providers/gemini`, `ob-server` (`/mcp`) | Tes kesetaraan dengan gsb lulus; chat, responses, gambar, MCP `web_search` jalan dengan akun asli | 7–10 hari |
| M3 | `freelane` + combo chain + jobs + halaman Logs & Usage | `providers/freelane`, `onebridge` (jobs), `web/features/logs,usage` | Model free lane muncul dan menjawab; combo pindah model saat upstream 429 | 4–5 hari |
| M4 | Modul agy | `ob-agy` | Ke-100 test case agyp lulus dalam Rust; `onebridge agy use best` memilih akun yang sama dengan `agyp use best` pada data yang sama | 4–6 hari |
| M5 | Import + migrasi bbserver + Mac | `onebridge` (`import`), `deploy/` | Semua node 9router lewat OneBridge 7 hari tanpa regresi; service lama dihapus | 3–4 hari + 7 hari observasi |

Perkiraan dihitung untuk owner + agent paruh waktu: total sekitar 5–7 minggu sampai service lama dimatikan. M2 (gemini) paling berisiko molor karena perilaku gsb paling banyak. Fase berikutnya mulai hanya bila kriteria "Selesai bila" fase sebelumnya terbukti.

## 11. Risiko

- **ToS dan akun**: Gemini Web via cookie, auto-report iklan FreePi ("klaim iklan yang tidak dilihat", bisa memicu review akun), rotasi akun agy (Google menyebut rotasi multi-akun bisa terlihat seperti pooling), Command Code tidak resmi (ToS Command Code berlaku). OneBridge tidak menambah risiko baru, tapi menyatukan semuanya di satu tempat. Auto-ad dan auto-switch agy tetap bisa dimatikan per provider.
- **Upstream berubah tanpa pemberitahuan** (nama model Gemini, versi klien FreePi, versi CLI Command Code di header, endpoint OFM). Mitigasi: tiap provider crate sendiri; satu provider rusak tidak menjatuhkan yang lain, dan dashboard menandainya. Nilai yang sering berubah (versi klien) ada di config, bukan di kode.
- **Ukuran pekerjaan**: semua bridge ditulis baru di Rust; perilaku gsb (~58k baris Go) paling besar dan paling banyak quirk. Mitigasi: catatan perilaku per provider sebelum menulis kode, rekaman trafik asli sebagai fixture, dan tes kesetaraan dengan bridge lama sebelum mematikannya.
- **Build lebih berat**: compile Rust lebih lama dan BoringSSL butuh `cmake` + compiler C/C++. Mitigasi: cache CI, build release di runner asli per target.
- **Lisensi**: freepi-bridge GPL-3.0. Karena ditulis ulang dari perilaku dan hanya dipakai pribadi, aman. gsb, OFM, dan CommandCode-Bridge MIT. Jika binary OneBridge nanti dibagikan, port freepi perlu dicek ulang.

## 12. Metrik keberhasilan

- Jumlah proses bridge di bbserver: 4 → 1. Di Mac: freepi, freecode, agyp → 1. Plugin Command Code di CLIProxyAPI → dicabut.
- Semua cek harian (status, kuota, error) dari satu halaman dalam < 10 detik.
- Overhead OneBridge terhadap TTFT upstream < 5 ms p95 (diukur di log dan di benchmark CI).
- Token/s yang diterima klien = token/s upstream (selisih < 1%).
- RAM idle `onebridge` di bbserver < 30 MB.
- Tidak ada perubahan config di omp untuk model yang sudah dipakai.
- Menambah provider baru = satu crate baru di `crates/providers/` + satu baris di registry, tanpa mengubah router atau API.

## 13. Keputusan (owner, 2026-12-06)

1. **freecode di bbserver**: OneBridge bbserver memakai egress proxy per provider (`ONEBRIDGE_EGRESS_FREECODE`, SOCKS lewat Mac), supaya dashboard tetap satu. Mac tetap menjadi jalur keluar freecode.
2. **agy**: modul `ob-agy` hanya di Mac dulu. bbserver sudah punya agy CLI untuk provider 9router `agcpy`; itu tidak disentuh sampai M5 selesai, lalu dinilai ulang.
3. **Fitur OFM lain** (token saver, Headroom, account channel): tidak dibawa.
4. **Port**: `20140`, berdampingan dengan service lama selama migrasi.
5. **Command Code**: provider `commandcode` jalan di bbserver.
6. **Repo**: `badrylabs/onebridge`, private, tanpa lisensi publik (lihat §11 Lisensi).
7. **Target deploy**: bbserver (Debian 12, x86_64, 2 vCPU / 4 GB RAM, swap sudah terpakai, jadi RAM idle kecil penting) sebagai instance utama, ditambah Mac (LaunchAgent) untuk agy dan egress freecode.
