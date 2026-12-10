# PRD: OneBridge — satu binary, satu dashboard untuk semua bridge AI

Status: disetujui owner, belum mulai implementasi · Tanggal: 2026-12-06, diperbarui 2026-12-07 · Repo: `BadryansahBangsawan/onebridge` (dipindah dari org `badrylabs` 2026-12-08) (private) · Folder kerja: `bridge/OneBrige` · Sumber pembanding: `bridge/remake-to-one-bridge/`

Isi: 1 Masalah · 2 Tujuan · 3 Bukan tujuan · 4 Pengguna · 5 Arsitektur · 6 API · 7 Dashboard · 8 Data dan keamanan · 9 Migrasi · 10 Tahapan · 11 Risiko · 12 Metrik · 13 Keputusan

## 1. Masalah

Sekarang ada enam proyek terpisah, empat bahasa, enam state store, dan beberapa proses yang harus dijaga:

| Proyek | Bahasa | Fungsi | Port / proses saat ini | State |
|---|---|---|---|---|
| `freecode-bridge` (milik owner) | Go, stdlib, ~4,2k baris produksi (5.825 termasuk tes) | Akun freecode.sh → OpenAI API. OAuth device code + DPoP ES256, terjemah OpenAI ⇄ Anthropic Messages | `:8788`, di Mac (IP bbserver diblok upstream; dipakai lewat SSH reverse tunnel) | `~/.freecode-bridge` |
| `freepi-bridge` (ihsan-ramadhan, GPL-3.0) | Rust, ~3,6k baris produksi (4.438 termasuk tes) | Akun FreePi → OpenAI API. Lapor impresi iklan otomatis, antre 1 request per akun, reset session slot, fallback `model_at_capacity` | `:8787` (Mac), `:8787` + `:8790` (bbserver, 2 akun = 2 service) | `~/.freepi-bridge` |
| `gemini-stealth-bridge` / `gsb` (azrinaldi, MIT) | Go, ~28k baris produksi (58.160 termasuk tes) | Gemini Web (cookie) → Chat Completions, Responses, gambar, video, MCP `web_search`. Pool multi-akun, kuota 5 jam/mingguan, failover, Web UI `/ui` | `:20133`, bbserver | `~/.gemini-stealth-bridge` |
| `dsh-our-free-model` / OFM (Ebony-Vinyl, MIT) | JavaScript | Plugin dsh + mode standalone: free lane OpenCode tanpa login, Kilo free pool, combo/fallback chain, gateway 3 protokol, dashboard token & kecepatan | `:18900`, bbserver (`ofm.service`) | `~/.our-free-model` |
| `CommandCode-Bridge` (Agoy, MIT) | Go, plugin `c-shared` CPA | Akun Command Code (API key `user_…`, plan owner: **Go**) → OpenAI API. Terjemah request ke `alpha/generate`, stream NDJSON → SSE, prioritas per plan, pilihan model + alias per akun | Bukan proses sendiri; omp memakai provider bawaan `commandcode`, 9router memakai provider native `cmc` | `~/.commandcode/auth.json`; auth file CPA `commandcode-bridge-*.json` hanya bila ada |
| `agy-profiler` / `agyp` (milik owner) | TypeScript, ~3,6k baris produksi + 1,4k tes, 100 tes | Bukan bridge: multi-akun untuk CLI `agy`, profil di keyring, kuota lewat `agy usage --json`, auto-switch dengan reserve global 5%; kandidat dibatasi ke grup label yang sama | CLI, di Mac | `~/.agy-profiler` + keyring OS |

Akibatnya: tiap bridge punya CLI, config, log, dan UI sendiri. Cek kesehatan, kuota, dan error harus buka banyak tempat. 9router-go menyimpan banyak provider node yang masing-masing menunjuk port berbeda.

Catatan inventory 2026-12-06: `freecode-bridge` berhenti di Mac dan node `freecode` sudah dihapus dari 9router-go (4 Des 2026); CPA tidak terpasang di mesin mana pun, jadi `CommandCode-Bridge` tidak dimuat oleh apa pun.

## 2. Tujuan

1. **Satu binary** `onebridge` (Rust, satu file, tanpa runtime lain) yang menggantikan freecode-bridge, freepi-bridge, gsb, CommandCode-Bridge, bagian OFM yang dipakai, dan `agyp`.
2. **Lebih cepat dan lebih ringan dari bridge aslinya.** Overhead proxy terhadap TTFT di bawah 5 ms p95, token/s sama dengan upstream (proxy tidak boleh menahan stream), RAM idle kecil. Dasar pemilihan Rust: benchmark 2026-12-06 (ADR 0001).
3. **Satu dashboard** web yang tertanam di binary itu, untuk semua provider, akun, kuota, model, log, dan pemakaian, termasuk akun agy.
4. **Satu port, satu API key, satu folder state, satu systemd unit** per mesin.
5. **Klien lama tidak perlu diubah** saat pindah: model id yang sekarang dipakai omp dan 9router (`gsb/...`, `freepi/...`, `fpi/...`, `fp/...`, `ofm/...`, `cmc/...`) tetap jalan sebagai alias di `/v1`; node 9router juga bisa pindah ke `/p/<provider>/v1`, yang menerima id tanpa prefiks.
6. **Kode yang rapi dan mudah dirawat**: tiap provider adalah crate sendiri di balik satu trait, sehingga menambah, memperbaiki, atau mematikan satu provider tidak menyentuh yang lain. Batas antar modul dijaga oleh compiler, bukan oleh disiplin.

## 3. Bukan tujuan

- **Menyalin kode sumber bridge lama.** Yang diambil hanya cara kerjanya: endpoint, header, alur auth, format stream, kode error, dan quirk upstream. Implementasinya ditulis baru untuk OneBridge dan dioptimasi untuk arsitektur ini. Satu pengecualian: `agyp` milik owner sendiri, jadi logikanya di-port langsung ke Rust lalu disesuaikan (§5.7).
- Menggantikan **9router-go**. 9router tetap gateway utama; OneBridge adalah *upstream*-nya.
- Mem-port seluruh OFM: 10 account channel (Qoder, TRAE, Cline, dst.), 77 aggregator provider, plugin center, EAC, Magpie, updater bertanda tangan. 9router sudah mengurus key-based provider.
- Membawa ABI plugin CPA. Command Code menjadi provider biasa di OneBridge; CPA tidak terpasang di mesin mana pun, jadi tidak ada plugin yang perlu dipertahankan.
- **`/v1/messages` (Anthropic Messages)**: tidak disediakan. Inventory 2026-12-06 menemukan 0 request dalam 7 hari di 9router-go, OFM, gsb, FreePi, bansos, dan journal nginx; 3.644 request historis terakhir 2026-10-21, dan Claude Code di Mac tidak memakai `ANTHROPIC_BASE_URL`. Tidak ada klien aktif.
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
| **Model dan provider tidak dikodekan** | OneBridge akan terus ditambah bridge baru, jadi tidak ada daftar model di kode. Katalog model ditemukan saat runtime dari tiap provider (§5.6.2); alias, prefiks lama, dan kemampuan model adalah data di DB yang bisa diubah dari dashboard. Bridge baru yang sudah bicara OpenAI cukup didaftarkan dari dashboard tanpa build ulang; hanya protokol baru yang butuh crate. |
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
│   │   ├── commandcode/          # perilaku CommandCode-Bridge: alpha/generate, NDJSON → event, katalog, plan
│   │   ├── antigravity/          # jalur langsung Cloud Code (cara 9router-go) + aturan aman agyp, OAuth Google
│   │   └── openai-compat/        # provider generik untuk bridge OpenAI-compatible yang didaftarkan dari dashboard
│   ├── ob-router/                # resolusi model, pemilihan akun, failover, combo chain, gerbang RPM dan concurrency
│   ├── ob-agy/                   # port agyp ke Rust: vault, keyring, usage, best/auto, login terisolasi, drift model
│   ├── ob-store/                 # SQLite (rusqlite): migrasi tertanam, repository, penulis log ber-batch, segel kredensial
│   └── ob-server/                # HTTP (axum): /v1, /p/<provider>/v1, /api/admin, /mcp; auth key; bus event + SSE;
│                                 #   dashboard tertanam (rust-embed)
├── web/                          # sumber dashboard: Vite + React + TanStack Router + TanStack Query + Tailwind
├── deploy/                       # onebridge.service (systemd), dev.onebridge.plist (LaunchAgent)
├── design/                       # onebridge-dashboard.fig (Pairdraw)
├── docs/specs/ · docs/adr/ · docs/behavior/
├── Makefile                      # check, web, build, release, deploy
└── rust-toolchain.toml           # versi Rust dikunci
```

### 5.3 Stack

| Kebutuhan | Pilihan | Catatan |
|---|---|---|
| Runtime async | `tokio` (multi-thread) | |
| Server HTTP | `axum` 0.8 di atas `hyper` 1 | `TCP_NODELAY` aktif; setelah commit point (§5.8) SSE ditulis per event tanpa buffer tambahan |
| Client upstream umum | `reqwest` (rustls) | freecode, freepi, freelane, commandcode, antigravity. Satu client per provider (per `proxy_url`), koneksi dipakai ulang |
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
| JWT | `jsonwebtoken` | Validasi `Cf-Access-Jwt-Assertion` terhadap JWK tim Access (RS256); juga membaca klaim `exp`/`sub` JWT FreePi tanpa verifikasi |
| CDP untuk Login with Google | `tokio-tungstenite` | Hanya dua perintah CDP (`Storage.getCookies`, `Network.getAllCookies`); tanpa framework otomasi browser, supaya Chrome tidak membawa penanda otomasi |

### 5.4 Peta dependency antar crate

```
onebridge (bin)
   ├── ob-server ──► ob-router, ob-store, ob-agy (fitur `agy`)
   ├── ob-agy
   ├── ob-router
   ├── ob-store
   └── providers/* ── semua provider dan ob-router hanya bergantung pada ob-core

  ob-core ← bergantung pada nothing internal
  ob-store, ob-agy, ob-server tidak dikenal oleh provider. Penghubungnya trait di ob-core
  (CredentialSink, EventSink, AccountLease) yang diimplementasikan di onebridge saat merakit;
  AccountLease dipasok ob-agy supaya router tahu akun `linked_to_agy` yang sedang dipakai CLI agy.
  ob-server memakai ob-store langsung untuk admin CRUD, auth API key, dan query log.
```

Karena arah ini ada di `Cargo.toml`, tes arsitektur terpisah tidak diperlukan; cukup satu tes `cargo metadata` yang memastikan tidak ada crate provider yang menambah dependency internal selain `ob-core`.

### 5.5 Trait provider

Trait dasar sengaja kecil. Kemampuan tambahan diekspos lewat method yang mengembalikan `Option`, jadi provider tanpa gambar atau login tidak perlu menulis method kosong.

```rust
#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &str;                  // "gemini", "freecode", …, atau id instance openai-compat ("nexa")
    async fn models(&self, acc: &Account) -> Result<Vec<Model>, ChatError>;
    async fn chat(&self, acc: &Account, req: ChatRequest) -> Result<EventStream, ChatError>;
    async fn quota(&self, acc: &Account) -> Result<Quota, ChatError>;

    // Opsional
    fn responder(&self) -> Option<&dyn Responder> { None }   // gemini native Responses (tetap lewat router)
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
| Error = `ChatError` dengan `Kind` (Auth, Quota, RateLimit, Capacity, Upstream, BadRequest, Unsupported, Banned), `retry_after`, `code` upstream asli | Router memutuskan failover dari `Kind`, API memetakan `Kind` ke status HTTP |
| Provider tidak pernah memilih akun lain sendiri | Failover hanya di router, supaya aturan dan lognya satu tempat |
| Kredensial yang berubah (token refresh, cookie rotate) disimpan lewat `CredentialSink` | Provider tidak tahu tentang SQLite atau enkripsi |
| Stream yang di-drop (klien putus) langsung membatalkan request upstream | Tidak ada kuota terbuang untuk jawaban yang tidak dibaca |
| `Banned` (mis. `403 TOS_VIOLATION`, FreePi `account_review`) membuat akun `quarantined` permanen sampai dibuka manual; Antigravity `403 PERMISSION_DENIED` hanya Banned bila alasannya eksplisit `TOS_VIOLATION`, sedangkan `VALIDATION_REQUIRED` ("Verify your account") = `expired` (owner memverifikasi akun) | Akun yang ditandai upstream tidak boleh dicoba ulang otomatis |

`Responder` bukan jalur pintas: request Responses tetap melewati router (admission, commit point, failover, system prompt, log). Inputnya `ChatRequest` plus field khusus Responses (`previous_response_id`, item native), keluarannya `EventStream` yang sama; provider tanpa `Responder` dilayani adapter Responses → Chat di `ob-server`.

Arti tiap `Kind` untuk router dan API:

| Kind | Pindah akun | Pindah langkah combo/auto | HTTP bila semua gagal sebelum header |
|---|---|---|---|
| Auth | ya (akun `expired`) | ya | 502 `upstream_auth` (bukan 401, supaya klien tidak mengira key-nya salah) |
| Quota | ya | ya | 429 + `Retry-After` |
| RateLimit | ya (kecuali strategi `sticky`, §5.9) | ya | 429 + `Retry-After` |
| Capacity | tidak (berlaku untuk model, bukan akun) | ya | 503 |
| Upstream | ya (kecuali `sticky`) | ya | 502 |
| Banned | ya (akun `quarantined`) | ya | 502 `upstream_account_banned` |
| BadRequest, Unsupported | tidak | tidak | 400 |

Model belum dikenal dalam mode `strict` → 404 `model_not_found`; shutdown → 503.

`Loginer` punya satu bentuk alur per provider: `Popup` (Chrome lokal, gemini dan antigravity), `Url { connect_url, code }` (FreePi), `DeviceCode` (freecode), atau `Paste` (API key/impor). `start()` mengembalikan id percobaan yang buram; rahasia alur (`poll_secret`, verifier, port CDP) tetap di server. Detail di §5.6.3.

### 5.6 Provider

| Provider | Perilaku yang diambil | Yang dibuat lebih baik di OneBridge |
|---|---|---|
| `gemini` | Jar sesi Google lengkap (23 cookie, termasuk `OSID`, `LSID`, `SIDCC`; urutan dipertahankan), rotasi dua jalur 9 mnt (60 dtk–1 jam), parser stream JSPB Gemini Web, kode `1016` → akun `expired` + login ulang, kuota 5 jam/mingguan dengan bucket sintetis per model, gambar/video, grounding untuk MCP `web_search`, tool bridge, alias model gsb | Koneksi `wreq` dihangatkan saat start; kuota dan cooldown per model di memori; status akun yang lebih rinci tampil di dashboard; tambah akun lewat **Login with Google** (§5.6.3) |
| `freecode` | Device code OAuth, kunci DPoP ES256 per login/kredensial, header identitas klien (`x-freecode-version/-platform/-architecture/-device-label/-installation` + payload machine identity), terjemah OpenAI ⇄ Anthropic Messages, batas body 8 MiB, refresh lazy 60 dtk sebelum kedaluwarsa (single-flight), alias `deepseek-4.1-flash-10-17` → `free` | Egress per provider (§13.1); state refresh terlihat di dashboard |
| `freepi` | Versi klien (`x-client-version`, fallback `0.6.28`), lapor impresi iklan hanya saat `FREEPI_AUTO_AD=on` (default on) pada `403 ads_required` dan `409 model_at_capacity` dengan throttle 10 dtk; antre 1 request per akun (`FREEPI_MAX_INFLIGHT`, `0` = mati) tunggu 30 dtk; `/session/reset` hanya pada `409 concurrent_session` lalu retry sekali; fallback `model_at_capacity` → lapor iklan → retry sekali → `default_model` (nama model ditulis balik) | **Multi-akun**: banyak akun FreePi di satu instance, ditambah lewat **Sign in with GitHub** dari dashboard (§5.6.3); sesi, antrean, iklan, identitas klien, dan cooldown per akun (§5.6.1); lapor iklan hanya untuk akun yang baru dipakai; antrean dengan batas waktu yang terlihat di dashboard |
| `freelane` (id provider `free`) | OpenCode tanpa login dan Kilo free pool dari OFM; probe ketersediaan opt-in (default mati); combo `fallback`/`round-robin` dengan stickiness; id `opencode/...` dan `kilo-auto/free` | Model yang gagal probe (saat probe aktif) disembunyikan dari `/v1/models` sampai pulih |
| `commandcode` | API key `user_…` atau impor `~/.commandcode/auth.json`; `POST https://api.commandcode.ai/alpha/generate` dengan `Authorization: Bearer`, `X-Cli-Environment: production`, `X-Command-Code-Version: 1.26.0`, `X-Session-Id` baru tiap request; stream NDJSON (`text-delta`, `reasoning-*`, `tool-input-*`, `tool-call`, `finish-step`, `finish`, `error`) → `ChatEvent`; akun tanpa model terpilih tidak mengekspos model (request 400); katalog `GET /provider/v1/models`; pilihan model dan alias per akun; prioritas preset plan (Go 7, GOAT 6, Pro 5, Team 4, Max 10x 3, Max 20x 2, Provider 1) + override 1–10; usage di terminal chunk hanya bila `stream_options.include_usage` | Berjalan sebagai provider biasa, tanpa CPA. Id model boleh berisi `:` sehingga model gratis `stealth/glyph-cluster:free` dan `thinkingmachines/inkling-2-small:free` bisa dipakai (batasan `:` pada alias di bridge asli dihapus). Usage lengkap dicatat di Logs; ke klien dikirim sesuai `stream_options.include_usage`. |
| `antigravity` | Jalur langsung 9router-go: chat ke `https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse` (`:generateContent` untuk non-stream), onboarding `loadCodeAssist`/`onboardUser` di `cloudcode-pa` prod, katalog dan kuota dari `fetchAvailableModels` + `retrieveUserQuotaSummary`, envelope `AntigravityRequest` (`project`, `model`, `requestId`, tanpa `requestType` untuk chat), OAuth Google dengan refresh di `oauth2.googleapis.com/token` | Secepat 9router (tanpa spawn `agy`, koneksi HTTP/2 hangat, overhead relay puluhan ms) tapi memakai aturan aman agyp ditambah pengaman jalur langsung (§5.6.1): 1 request per akun, jeda antar request, akun lengket sampai reserve, batas pindah akun per jam, egress residensial wajib, `TOS_VIOLATION` → `quarantined` permanen. Akun ditambah lewat **Login with Google** (§5.6.3) |

Nama crate `providers/freelane`, tetapi id provider-nya `free`: itu yang dipakai di `ONEBRIDGE_PROVIDERS`, prefiks `/v1` (`free/<model>`), `/p/free/v1`, dan kolom `provider` di DB. Kata "freelane" di dokumen ini merujuk ke provider `free`.

### 5.6.1 Perilaku yang wajib ditiru

Rincian endpoint, header, dan kode error per provider disimpan di `docs/behavior/<provider>.md`, bukan di PRD. Tabel ini kontrak minimum yang harus ditiru, atau sengaja diubah dengan alasan tertulis.

| Provider | Perilaku wajib |
|---|---|
| `freecode` | Header identitas tiap request: `user-agent: FreeCode/<versi>` dan `x-freecode-version`, `-platform`, `-architecture`, `-device-label`, `-installation`, plus payload machine identity; installation id `h1_<64 hex>` di `meta.installation` akun (fallback stabil `h1_<sha256(id akun)>`, tanpa file state). Refresh lazy 60 dtk sebelum expiry, single-flight, refresh token diputar dan dibaca ulang. Terjemah OpenAI → Anthropic (messages, tools, `tool_choice`, `thinking`/`redacted_thinking`, `tool_use`); `n>1` ditolak, `response_format` dicek, `stream_options.include_usage` dihormati. Batas body 8 MiB (ditegakkan ob-server); `x-freecode-request-id` masuk pesan error dan log (trait belum punya kanal header respons); katalog cache 5 mnt + alias `deepseek-4.1-flash-10-17` → `free`. Error Anthropic/OAuth dipetakan; 401/403 → `Kind::Auth` (502 ke klien, status asli di `upstream_status`), 429 dipertahankan, 5xx → 502, `code`/`type` asli disimpan; `quota()` kosong karena upstream tidak punya endpoint kuota. Diubah dari bridge lama: `thinking`/`redacted_thinking` keluar sebagai `ChatEvent::Reasoning` (dulu dibuang; `redacted_thinking` mengirim `data` buramnya sebagai teks reasoning) dan token cache Anthropic masuk `Usage`; refresh reaktif saat 401 juga single-flight, dikunci pada access token yang ditolak; identitas klien dipatok `darwin`/`arm64` walau berjalan di Linux bbserver; probe machine identity yang gagal tidak disimpan permanen. |
| `freepi` | Header `x-client-version` (cache global 60 dtk single-flight, stale-while-revalidate: request memakai nilai lama sementara nilai baru diambil di latar; fallback `0.6.28`); `x-session-id` = UUID tetap **per akun**, disimpan di `accounts.meta` (dibuat saat login atau pemakaian pertama, diganti hanya saat login ulang; tidak saat restart dan tidak saat `/session/reset`, yang melepas sesi lain, karena tiap id baru memakan satu dari 4 slot sesi akun; tidak pernah acak per request dan tidak diteruskan dari klien); `x-turn-id` baru per percobaan, dipakai juga oleh `/ads/next` reaktif percobaan itu; `x-client-os`/`-arch`/`-timezone`/`-locale` per akun (gaya Node `darwin`/`arm64`) di `/ads/*`. Ad report hanya bila auto-ad efektif on (= toggle provider di Settings, default dari `FREEPI_AUTO_AD=on`, **dan** toggle akun `meta.auto_ad`), pada `403 ads_required` dan `409 model_at_capacity`, throttle 10 dtk: `GET /ads/next?slot=banner` + `x-ad-trigger: user_message` + `x-ad-context` base64url (1.000 char per pesan, 4 KiB), ikuti pixel `imp_url`, lalu `POST /ads/impression`; single-flight per akun tanpa lock melewati `await`, `last_ad_reported_at` diperbarui hanya pada 2xx; `x-ad-context` bisa dimatikan per akun (`meta.ad_context = none`, toggle di kartu akun). `/session/reset` hanya pada `409 concurrent_session`, memakai JWT akun itu, retry sekali. `model_at_capacity`: lapor iklan, retry model yang sama sekali, lalu `default_model` dan tulis balik nama model yang diminta di JSON **dan** chunk SSE. Fallback `default_model` hanya untuk request langsung `freepi/<model>` (paritas); bila request datang dari combo atau `auto/*` yang masih punya langkah berikutnya (`ChatRequest.allow_model_fallback = false`), provider mengembalikan `Kind::Capacity` supaya router pindah langkah. Antre `FREEPI_MAX_INFLIGHT=1` **per akun** (0 = mati); router memilih akun idle dulu, baru antre maks 30 dtk, timeout → 429 + `Retry-After: 5`. Error dibaca dari JSON terstruktur (`code`, `clears_at`, `retry_after_seconds`) + header `Retry-After`, bukan pencocokan substring; cakupan cooldown per kode ada di tabel FreePi di bawah. SSE diteruskan apa adanya. Kode yang dipertahankan: `ads_required`, `concurrent_session`, `model_at_capacity`, `429 concurrent`, `hourly_ceiling`, `premium_allowance`, `image_input_not_allowed`, `reward_required`, `context_ceiling`, `daily_cap`, `rolling_cap`, `global_cap`, `upgrade_required`. |
| `gemini` | Jar sampai 23 cookie; jar yang terbukti jalan di gsb (spike M0, `docs/behavior/m0-spikes.md`) berisi 17 tanpa `AEC`, `LSID`, `__Host-*`, `ACCOUNT_CHOOSER`, jadi subset diterima asal cookie inti ada dan yang ada dipertahankan (`SID`, `HSID`, `SSID`, `APISID`, `SAPISID`, `OSID`, `__Secure-OSID`, `__Secure-1PSID`, `__Secure-1PAPISID`, `__Secure-3PSID`, `__Secure-3PAPISID`, `__Secure-1PSIDTS`, `__Secure-3PSIDTS`, `SIDCC`, `__Secure-1PSIDCC`, `__Secure-3PSIDCC`, `NID`, `AEC`, `LSID`, `__Host-1PLSID`, `__Host-3PLSID`, `__Host-GAPS`, `ACCOUNT_CHOOSER`), urutan dipertahankan, marker hapus ditangani. Rotasi dua jalur: sentinel `[000,"-0000000000000000000"]` ke `/RotateCookies` (min 60 dtk) dan iframe `/RotateCookiesPage?og_pid=658` untuk SIDCC; default 9 mnt, clamp 60 dtk–1 jam. Kode Google `1016` → akun `expired` + login ulang. Kuota 5 jam + mingguan, preflight `strict`, bucket sintetis per model (`sub:<model>`), refresh cooldown 45 dtk dengan backoff maks 15 mnt. Failover gsb (`BRIDGE_MAX_ATTEMPTS=3`, `BRIDGE_MAX_UPSTREAM_ATTEMPTS=3`, budget 150 dtk, reasoning tidak menghalangi) **diganti** aturan OneBridge: maks 3 percobaan total dan commit point (§5.8, §5.9), budget 150 dtk tetap. Status gsb dipetakan ke status OneBridge (§5.9): `ok` → `active`, `disabled` → `paused`, sisanya sama. Stream: keepalive sebelum commit point, stall/first-byte/no-frame timeout, session cache/continuation, guard tool block. Rute gsb hanya acuan paritas; padanan OneBridge ada di §6 (`/p/gemini/v1` memetakan `/v1/chat/completions`, `/v1/responses`, `/v1/models`, `/v1/images/generations`, `/v1/videos/generations`; rute admin, MCP, dan UI gsb tidak dipetakan). Dipertahankan dari gsb: cookie dibuang saat redirect media keluar dari `.google.com`, scrub DSML, guard `cookieGen`. Ditambah: fetch `image_url` remote lewat filter SSRF saat dial; prefiks peran di teks prompt (`User:`, `[System note:`, `[System correction:`) disaring; cache sesi/continuation memakai lease eksklusif per sesi; identitas model diverifikasi (tolak downgrade) sebelum delta pertama diteruskan. Login browser: §5.6.3. |
| `commandcode` | Header `Authorization: Bearer`, `Content-Type`, `X-Cli-Environment: production`, `X-Command-Code-Version: 1.26.0`, `X-Session-Id` baru tiap request. Akun tanpa model terpilih tidak mengekspos model; request ke model tak terpilih 400, juga dalam mode `passthrough` (allowlist `account_models` menang atas passthrough). Alias client-visible ditulis ke model upstream; bridge lama menolak `:` di alias/model — OneBridge menghapus batasan itu (keputusan, bukan bug). Prioritas preset (Go 7, GOAT 6, Pro 5, Team 4, Max 10x 3, Max 20x 2, Provider 1, unspecified 0) + override 1–10. NDJSON `text-delta`, `reasoning-delta`, `tool-input-start/delta/end`, `tool-call`, `finish-step`, `finish`, `error`; `finish-step` membawa usage, `finish` menutup stream. Usage lengkap di non-stream dan terminal chunk hanya bila `stream_options.include_usage`. Error: `invalid_credentials` 401, model tak terpilih 400, upstream/stream 502, malformed 502, shutdown 503. Ditambah: key divalidasi saat Add account lewat `GET /provider/v1/models` (tidak membakar kuota inference); `toolName` pada pesan `role: "tool"` tanpa `name` diambil dari `tool_calls` assistant sebelumnya; body error asli 400/401/403/429 direkam di `docs/behavior/commandcode.md`. |
| `freelane` | OpenCode: `https://opencode.ai/inference/v1/chat/completions`, `authorization: Bearer public`, `x-opencode-session-id` = `x-opencode-session`, id sesi `ses_` + 12 hex, UA tanpa `deepseek-harness`, tool `bash` dan `read` wajib punya minimal satu properti schema; 403 region, 429 kuota (cooldown dari `Retry-After`, di-clamp maks 30 mnt; tanpa header pakai tangga cooldown biasa, bukan window tetap 6 jam). Kilo: `https://api.kilo.ai/api/gateway/chat/completions`, daftar `isFree: true` termasuk `kilo-auto/free`, tanpa key; (cek live 2026-12-07: Kilo menjawab; OpenCode menolak semua klien non-resmi dengan `429 FreeUsageLimitError`, lihat `docs/behavior/freelane.md`); prompt bisa dicatat upstream. Probe opt-in dan disimpan; run pertama tidak probe; model tak tersedia dibuang dari picker; cache bertahan saat upstream gagal. Combo `fallback` selalu mulai dari head; `round-robin` dengan stickiness N putaran; langkah yang gagal sebelum commit point (§5.8) dibuang. Timeout connect/header terpisah dari timeout stream; body error non-SSE dibaca dengan batas ukuran; langkah combo yang dihentikan karena hening ditutup dengan `await` sebelum langkah berikutnya. |
| `antigravity` | Header `Authorization: Bearer`, `User-Agent` CLI Antigravity, `X-Client-Name: antigravity`, `X-Client-Version`; versi, `cl`, dan platform disimpan di config (bukan kode) dan **satu identitas yang konsisten**: `os_type` di UA sama dengan `platform` di `lcaMetadata` (9router-go mematok UA `windows/amd64` tapi mengirim OS host di `lcaMetadata`; jangan ditiru). Request: envelope `AntigravityRequest`, `requestType` dihapus untuk chat (dengan `agent` kena bucket kuota kecil palsu), model gambar tidak diekspos di versi pertama (bukan `MediaMaker`; `/v1/images/generations` tetap hanya gemini); `sessionId` deterministik dari kunci percakapan; nama tool klien diberi akhiran `_ide` dan dikembalikan di jawaban; `systemInstruction` identitas Antigravity ditambahkan bila belum ada; key yang ditolak Cloud Code dihapus, `maxOutputTokens` dibatasi. Project: `loadCodeAssist` (prod) → `onboardUser` maks 2× bila kosong; hasil kosong di-cache 10 mnt. Katalog `fetchAvailableModels` bersifat petunjuk: model baru diblok 6 jam per akun hanya setelah 404 asli. Kuota per model dari `remainingFraction`/`resetTime` (fraction hilang + reset di masa depan = 0%), refresh maks 1×/5 mnt (round 6; sebelumnya 30 dtk). Error: `429` apa pun tidak pernah dikirim ulang, akun didinginkan sesuai reset (round 6 menghapus retry `429 RESOURCE_EXHAUSTED` polos dengan `systemInstruction` dilipat); 400 thought signature → retry dengan signature default lalu tanpa signature; error transport → 502 tanpa menghukum akun; `invalid_grant`/`refresh_token_reused` → akun `expired`. **Pengaman wajib**: (1) concurrency 1 per akun (Google menolak panggilan paralel ke-4 dengan 429 yang meracuni akun), antrean maks 4, tunggu maks 60 dtk; (2) jeda minimal antar request per akun (default 1,5 dtk) + RPM; (3) strategi `sticky` (§5.9): satu akun aktif per `group_name` sampai bucket terendah ≤ reserve (default 5%) atau habis, tanpa round-robin per request, maks 2 pindah akun otomatis per jam, tidak pindah karena 5xx/429 sesaat; (4) percakapan lengket ke satu akun 6 jam; (5) egress wajib disetel eksplisit dan residensial: `ONEBRIDGE_EGRESS_ANTIGRAVITY` (SOCKS lewat Mac di bbserver) atau `proxy_url` akun, atau nilai `direct` hanya di instance Mac; kosong = provider tidak start; proxy mati → request ditolak, tidak pernah jatuh ke IP bbserver; (6) tidak ada sapuan latar ke akun idle: kuota, token, dan `catalog_sync` hanya memakai akun aktif per grup; akun idle on-demand saja; anggaran benchmark default 0; (7) `403 TOS_VIOLATION` (reason `TOS_VIOLATION`, atau `cloudcode-pa` + `PERMISSION_DENIED`, atau kalimat "disabled in this account for violation") → `quarantined` permanen, 0 retry, semua job akun berhenti, URL banding diekstrak (hanya host `forms.gle`, `accounts.google.com`, `docs.google.com/forms`) dan diredaksi di log, Telegram `acct:tos_ban:<id>`; (8) round 6: `TOS_VIOLATION` atau `VALIDATION_REQUIRED` di akun mana pun menghentikan seluruh lane (breaker), tidak mencoba akun lain, disimpan lintas restart, Telegram `lane:paused:antigravity`, hanya owner yang menyalakan lagi (lihat `docs/behavior/antigravity.md`). Provider hanya aktif bila `ONEBRIDGE_PROVIDERS` memuatnya (default tidak). Login/OAuth: client id dan secret dari config `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_ID`/`_SECRET` (nilai klien Antigravity publik, tidak dikodekan). |
| `agy` | Bukan provider `/v1`; perilaku perintah dan exit ada di §5.7. Model Antigravity di `/v1` dilayani provider `antigravity`. |

Cakupan error FreePi (urutan reset: `clears_at`, `retry_after_seconds`, `Retry-After`; tangga cooldown hanya bila ketiganya tidak ada):

| Cakupan | Kode | Aksi router |
|---|---|---|
| Per akun | `hourly_ceiling`, `rolling_cap` | Cooldown akun itu sampai waktu reset, failover |
| Per akun | `daily_cap` | Akun `exhausted` untuk model berbayar kredit sampai reset (default tengah malam UTC); model `free_unlimited` tetap jalan |
| Per akun + model | `premium_allowance`, `model_requires_credits`, `insufficient_credits`, `reward_required` | Cooldown `sub:<model>` sampai `refill_at` (atau 24 jam); model gratis di akun itu tetap aktif |
| Per akun | `403 ads_required` | Auto-ad efektif on: lapor iklan + retry sekali; off atau masih 403: cooldown akun 5 mnt, failover |
| Per akun | `409 concurrent_session` | Reset session akun itu (single-flight), retry sekali; masih gagal → cooldown 1 → 5 → 15 mnt |
| Per akun | `429 concurrent` | Tanpa cooldown panjang (2–5 dtk); langsung pilih akun idle lain |
| Per akun | `401`, `expired`, `expired_token`, `consent_required` | Akun `expired` (login ulang), notifikasi |
| Per akun | `account_review` | `Kind::Banned` → `quarantined`, Telegram `acct:review:<id>` |
| Provider | `global_cap`, `queue_wait` | Jeda seluruh provider sampai reset; tidak mencoba semua akun satu per satu |
| Provider | `upgrade_required` | Buang cache `client-version`, ambil ulang sekali, retry; masih gagal → provider `degraded` + notifikasi |
| Per model | `409 model_at_capacity` | Alur capacity di atas; bila model diganti `default_model`, router memberi cooldown `sub:<model>` 1–3 mnt untuk provider itu (dari `served_model` di `ChatEvent::Start`) |
| Per egress | `ip_blocked`, `region_unavailable` | Jeda semua akun FreePi yang memakai egress yang sama; akun dengan `proxy_url` lain tetap aktif |
| Klien | `context_ceiling`, `image_input_not_allowed`, `payload_too_large`, `bad_request`, `not_found` | Tanpa cooldown dan tanpa failover; error langsung ke klien |

### 5.6.2 Katalog model dinamis dan provider tambahan

Daftar model dan jumlah provider tidak diketahui di depan, jadi keduanya diperlakukan sebagai data:

| Aturan | Perilaku |
|---|---|
| Penemuan model | `models()` tiap akun dipanggil saat start, saat akun ditambah, tiap 6 jam (job `catalog_sync`), dan dari tombol Sync catalog. Hasilnya di-upsert ke tabel `models` dengan `first_seen_at`, `last_seen_at`, `state` (`new` → `active` → `gone`). Model yang tidak muncul lagi 2× sync berturut-turut menjadi `gone`, tidak dihapus, supaya log dan combo lama tetap terbaca. **Round 6 (v0.1.14):** `catalog_sync` tiap 2 jam, langsung diikuti health sweep (juga 60 dtk setelah start dan setelah Sync catalog untuk provider itu). Daftar untuk klien (`/v1/models`, `/p/<id>/v1/models`, tool MCP `models`, kandidat `auto/*`) hanya memuat model yang lolos: model baru `unknown` dan tersembunyi sampai lolos pertama; 2 sweep gagal berturut-turut menyembunyikan; `model_not_found`/404 atau `gone` langsung menyembunyikan; satu lolos menampilkan lagi; 429/kuota = model itu tidak dicek dan sweep lanjut ke model berikutnya (provider berhenti hanya bila gate lokal menolak atau tidak ada akun usable tersisa); model yang belum pernah lolos disembunyikan, termasuk baris lama (migration 0010, v0.1.15). Bukti lolos: request sukses asli dalam 2 jam di akun yang usable, atau satu probe kecil lewat router (gate tetap berlaku, akun banned/paused/leased dilewati, tidak dicatat di log/usage/statistik). Antigravity tidak pernah di-probe (risiko ban): hanya traffic asli dan katalog. Dashboard Models tetap menampilkan semua model dengan `health`, `health_reason`, `health_checked_ms`, `listed`. Lihat `docs/behavior/server.md`. |
| Model belum dikenal | Request `<provider>/<model>` yang belum ada di katalog tetap diteruskan ke provider (mode default `passthrough`); jawaban sukses menambah model itu ke katalog. Mode `strict` per provider menolak dengan 404 `model_not_found`. Mode provider bawaan disimpan di `settings` (`provider.<id>.mode`); instance `openai-compat` di `provider_instances.mode`. Jadi model baru upstream langsung bisa dipakai tanpa menunggu sync. |
| Kemampuan | Diambil dari metadata upstream bila ada (konteks, tools, vision, reasoning). Yang tidak diketahui ditandai `unknown`, bukan ditebak; probe opsional dari halaman Models mengisi `tools`/`vision`. Override manual disimpan di `model_overrides` dan menang atas hasil sync. |
| Alias dan prefiks | Alias model (`gemini-auto` → `gemini-adapts-to-your-needs`, `deepseek-4.1-flash-10-17` → `free`) dan prefiks lama (`gsb/`, `fpi/`, `fp/`, `ofm/`, `cmc/`, `ag/` + `agcpy/` → `antigravity`) disimpan di tabel `aliases`, diisi seed migrasi, bisa ditambah dari dashboard. Router membacanya dari snapshot; tidak ada `match` nama model di kode. |
| Combo | Langkah combo menyimpan id model sebagai teks. Langkah yang modelnya `gone` dilewati, dicatat sebagai event, dan ditandai merah di editor combo. |
| Provider OpenAI-compatible | Provider `openai-compat` bisa punya banyak instance yang didaftarkan dari dashboard (Providers → Add provider): `id`/prefiks, base URL, jenis auth (`bearer`, header kustom, tanpa auth), header tambahan, sumber model (`GET /models` atau daftar manual), egress, gerbang RPM/concurrency. Instance tersimpan di tabel `provider_instances`, kredensialnya disegel seperti akun. Ini pola yang sama dengan provider node di 9router-go. |
| Protokol baru | Bridge yang protokolnya bukan OpenAI (cookie web, NDJSON, DPoP, iklan) tetap menjadi crate di `crates/providers/` di balik trait yang sama (§5.5). |

### 5.6.3 Tambah akun lewat login

Menambah akun harus semudah login biasa. Format file lama tetap bisa diimpor sebagai cadangan.

| Provider | Cara di dashboard | Di mana alurnya berjalan |
|---|---|---|
| `gemini` | **Login with Google**: jendela Chrome terbuka, owner login seperti biasa, cookie ditangkap otomatis | Instance Mac (butuh layar); untuk bbserver hasilnya diteruskan lewat peer |
| `antigravity` | **Login with Google** (OAuth consent Antigravity, callback loopback) | Instance Mac; untuk bbserver token diteruskan lewat peer |
| `freepi` | **Sign in with GitHub**: dashboard menampilkan kode konfirmasi dan tautan `connect_url`; owner membuka tautan di browser mana pun | Instance pemilik akun, termasuk bbserver dari dashboard remote |
| `freecode` | Device code (sudah ada) | Instance pemilik akun |
| `commandcode` | API key atau impor `~/.commandcode/auth.json` (alur bawaan bridge, tidak diubah) | Instance pemilik akun |
| `agy` | `onebridge agy login` (Chrome `--guest` seperti agyp) | Mac |

**Gemini (pola gsb).** Instance Mac mengambil kunci login (satu percobaan sekaligus, `409` bila sibuk), membuat folder sementara `0700`, lalu menjalankan Chrome stabil yang terpasang secara **headed** dengan `--user-data-dir=<tmp> --remote-debugging-address=127.0.0.1 --remote-debugging-port=<port bebas> --no-first-run --no-default-browser-check --disable-features=DeviceBoundSessionCredentials,BoundSessionCredentials,EnableBoundSessionCredentials,DeviceBoundSessions,DeviceBoundSessionsFederatedRegistration,DeviceBoundSessionsForRestrictedSites --new-window https://gemini.google.com/app`. Tidak pernah `--enable-automation`, `--remote-debugging-pipe`, `--headless`, atau `--guest`: flag itu membuat Google menolak login ("This browser or app may not be secure"). DBSC wajib mati, karena cookie yang terikat ke Secure Enclave Mac tidak bisa diputar di bbserver. Setelah halaman `gemini.google.com` tercapai, OneBridge memastikan URL WebSocket CDP persis `ws://127.0.0.1:<port>/devtools/...`, mengambil `auth_user` dari `/u/<N>/`, membaca cookie lewat CDP `Storage.getCookies` (cadangan `Network.getAllCookies`), menyimpan hanya cookie Google yang tidak berpartisi, lalu mematikan Chrome, menunggu prosesnya keluar, dan menghapus folder sementara sebelum cookie dipakai. Cookie wajib: `SAPISID`, `__Secure-1PSID`, `HSID`, `__Secure-1PSIDTS`, `OSID`. Batas waktu 5 menit.

**Antigravity.** Instance Mac membuka Chrome `--guest` tanpa flag debug ke halaman consent Google (`access_type=offline`, `prompt=consent`, scope yang sama dengan CLI Antigravity, redirect loopback `127.0.0.1:<port>/callback`), menukar kode menjadi refresh token dan mengambil email dari `id_token`. `loadCodeAssist`/`onboardUser` untuk project id dijalankan oleh instance target lewat egress-nya (§5.6.1 pengaman 5), bukan oleh Mac.

**FreePi.** Server memanggil `POST /auth/connect/start` (`consent_version` dari config, sekarang `"4"`), menyimpan `poll_secret` dan `token` di memori server saja (respons juga membawa `session_id`, `expires_in` 1800, `interval` 2 yang dipatuhi saat poll; token di `connect_url` ada di fragmen `#t=`), dan mengirim ke dashboard hanya id percobaan, `confirm_code`, dan `connect_url` (wajib `https://`, dibuka dengan `noopener noreferrer`, plus tombol salin untuk Incognito supaya sesi GitHub akun lain tidak terpakai). Server mem-poll `POST /auth/connect/poll` sampai token keluar (batas 30 mnt). Cadangan: GitHub device code (`/auth/github/device` → `/auth/consent` → `/auth/token`, batas 15 mnt). Token FreePi tidak punya refresh; saat kedaluwarsa akun menjadi `expired` dan dashboard menampilkan Re-login. Dashboard menampilkan ringkasan Terms FreePi sebelum login.

**Aturan bersama.**

- Rute: `POST /api/admin/login/start` (`provider`, `target_peer`, label/grup/`proxy_url`) → id percobaan; `GET /api/admin/login/{id}` (status, `confirm_code`, `connect_url`); `DELETE /api/admin/login/{id}` (batal); `POST /api/admin/accounts/import` (dipakai peer dan impor file); `GET /api/admin/capabilities`. Login selalu dimulai di instance lokal dengan `target_peer`, bukan lewat proxy `/api/admin/peers/{id}/*`.
- Alur login tersedia untuk semua provider bawaan di Mac walaupun provider itu tidak ada di `ONEBRIDGE_PROVIDERS` Mac (login ≠ melayani inference). Batas waktu: Gemini dan Antigravity 5 mnt, FreePi 30 mnt (device code 15 mnt).
- Akun target di bbserver: instance Mac meneruskan hasil login di memori lewat HTTPS ke `POST /api/admin/accounts/import` bbserver (service token Access + admin key, §8), tidak pernah menulisnya ke disk Mac. bbserver menjalankan `bootstrap` + `models` + `quota` dari egress-nya sendiri (atau `proxy_url` akun) sebelum menyimpan, dengan satu retry setelah 1,2 dtk; bila gagal (`auth_redirect`, `1016`, `403`), akun tidak disimpan dan dashboard menyarankan `proxy_url`.
- Dedupe per identitas upstream (email Google, FreePi `user_id`/`sub`): login ulang memperbarui akun yang sama, tidak membuat baris baru dan tidak menimpa akun lain diam-diam.
- Dashboard remote (`onebridge.badry.engineer`): `GET /api/admin/capabilities` melaporkan `browser_login: false`, jadi dialog Gemini/Antigravity menampilkan "Buka dari dashboard Mac" atau `onebridge login gemini --peer bbserver`, plus tempel cookie dari jendela Incognito sebagai cadangan. FreePi berjalan penuh dari dashboard remote.
- Percobaan login punya batas waktu; batal, panic, atau tab ditutup membersihkan folder sementara dan proses Chrome.

**Status implementasi (2026-12-07, v0.1.5).** Semua alur di atas sudah ada: FreePi Sign in with GitHub (Mac dan bbserver), freecode device code (Mac; bbserver diblokir upstream karena IP cloud), Login with Google untuk Gemini dan Antigravity di dashboard Mac, tempel cookie Gemini dan API key Command Code di semua instance, `target_peer` + `POST /api/admin/accounts/import` (kredensial dikirim dari memori dengan admin key peer yang disegel; tanpa Access, admin key saja), pilihan host di dialog Add account, login ulang lewat `account_id`, dan `onebridge login <provider> [--peer <id>]`. Dashboard remote mendapat `409 browser_login_unavailable` bila memulai alur popup. Belum dicoba sampai selesai dengan akun asli: Login with Google dan Sign in with GitHub (butuh owner).

### 5.7 Modul agy (`ob-agy`)

`agyp` wajib ikut penuh. Logikanya di-port dari TypeScript ke Rust, lalu disesuaikan supaya datanya ada di OneBridge dan tampil di dashboard.

| Fitur agyp | Di OneBridge |
|---|---|
| `adopt`, `login` (jendela Chrome guest terisolasi), `list`, `use`, `run` | `onebridge agy <perintah>`; binary yang dipanggil dengan nama `agyp` (symlink) menjalankan perintah yang sama, jadi kebiasaan lama tetap jalan |
| Metadata profil di `~/.agy-profiler/profiles.json` + katalog; refresh token di keyring OS service `agy-profiler`, fallback file 0600 di `~/.agy-profiler/secrets/` bila Secret Service tidak ada | Sama, lewat crate `keyring`; bukan satu folder biasa |
| Kuota lewat `agy usage --json` (tidak memanggil API Google langsung); output bisa terbungkus log chatter dan diekstrak dengan brace scanning; cache 1 mnt aktif / 5 mnt lainnya; `--all` memasang profil sementara lalu mengembalikan | Sama; hasilnya juga masuk `quota_buckets` sehingga tampil di halaman Accounts |
| `best` = `autorun` (pindah lalu menjalankan `agy`); `auto` = `use best` (pindah tanpa menjalankan); `run best` juga menjalankan; `use <target>` eksplisit mengabaikan grup/kuota; `--force` melewati guard proses berjalan. Selama skor (bucket terendah di semua grup kuota) di atas reserve, tetap di akun aktif. Bila tidak ada kandidat di grup label: `auto`/`use best` tetap di kredensial sekarang; `best`/`autorun` cetak reset terdekat lalu keluar tanpa menjalankan `agy` | Sama persis; ke-100 test case agyp ditulis ulang sebagai tes Rust dan wajib lulus |
| `min` (reserve global, default 5%) | Tetap; juga bisa diubah dari Settings |
| Pengaman proses: tidak menukar kredensial saat `agy` berjalan; fingerprint kredensial (SHA-256 prefix refresh token); kredensial live yang bukan profil tersimpan tidak disentuh; token yang di-refresh ditulis balik saat sesi selesai | Sama |
| `doctor`, deteksi perubahan katalog model (tambah/hapus/ganti nama) | Masuk `onebridge doctor` dan event dashboard |
| Diperbaiki saat port | Semua baca/tulis slot `gemini:antigravity` + `_switch`/`_pending` dijaga `flock` lintas proses (`~/.onebridge/agy-live.lock`) dan mutex per akun; subprocess `agy usage`/`models` punya timeout; fingerprint = 16 hex pertama SHA-256 refresh token; secret disimpan satu baris JSON; ekstraksi JSON sadar skema (bukan brace scanning buta); cache kuota 0% kedaluwarsa saat `reset_at <= now`; deteksi `agy` berjalan memakai nama executable `agy` dan mengabaikan `--bg-updater`. |

Catatan 2026-12-07: koneksi 9router `ag` dan `agcpy` sudah dihapus (5–6 Des). Model Antigravity kembali ke `/v1` lewat provider `antigravity` (jalur langsung, §5.6.1); `ob-agy` tetap Mac-only untuk berpindah akun CLI `agy`.

Berbagi akun antara CLI `agy` dan provider `antigravity`:

- Default: akun pool OneBridge terpisah dari akun pribadi CLI `agy`. Satu akun tidak pernah dipakai Mac dan bbserver bersamaan (dua IP dan dua OS untuk satu akun).
- Akun yang ditandai `linked_to_agy` (hanya instance Mac) memakai lease eksklusif: selama `agy` berjalan, provider tidak memakai akun itu dan tidak me-refresh tokennya.
- Refresh token single-flight: mutex per akun → `flock` → baca ulang kredensial terbaru (DB atau keyring, mana yang lebih baru) → cek masih kedaluwarsa → satu `POST oauth2.googleapis.com/token` (timeout 15 dtk) → simpan access token dan refresh token yang diputar. Refresh paralel dengan token yang sama membuat `invalid_grant` dan mematikan login.
- Sync-back dua arah: sebelum `agy` dijalankan, kredensial DB yang lebih baru ditulis ke slot `gemini:antigravity` (atomik, 0600); setelah `agy` keluar, slot dibaca lagi dan dicocokkan lewat fingerprint, dengan cadangan profil terakhir yang ditulis bila Google memutar refresh token di tengah sesi.
- Cache kuota latar dilewati selama `agy` berjalan dan tidak pernah memasang profil tidak aktif di belakang; profil lain hanya di-refresh lewat `--all`, tombol dashboard, atau MCP.

agy bukan `Provider`: ia tidak melayani `/v1`. Ia mengelola akun untuk CLI `agy` dan tampil di Accounts bersama akun provider lain.

### 5.8 Alur satu request

```
POST /v1/chat/completions  {model:"gemini/gemini-4-hydrogen", stream:true}
 1. ob-server   request id, batas body 8 MiB, tangkap panic per request
 2. auth        key → Principal (scopes: pool | group:<g> | account:<id>, plus mcp | mcp:admin); key salah → 401;
                request lewat Cloudflare Tunnel (header Cf-*) ke /v1, /p/*, /mcp → 404
 3. ob-server   decode JSON → ChatRequest; validasi → 400 unsupported_input
 4. ob-router   model id → (provider, model upstream) atau combo:<nama> → daftar langkah
 5. ob-router   kandidat akun dari snapshot di memori: aktif, punya model, kuota belum habis, tidak cooldown,
                di bawah RPM, dalam scope → urut menurut strategi (rotate | lru | fill-first | priority);
                akun pemilik cache percakapan didahulukan
 6. ob-router   ambil slot concurrency + token RPM akun secara atomik (antre maks N detik, lalu 429 + Retry-After);
                penolakan lokal tidak dihitung sebagai usage atau kegagalan upstream
 7. provider    chat(...) → EventStream
 8. ob-router   commit point = delta pertama apa pun (reasoning, konten, atau tool call). Reasoning langsung
                diteruskan tanpa ditahan, jadi failover hanya terjadi sebelum byte jawaban pertama dan reasoning
                dua percobaan tidak pernah tercampur; identitas model dicek di frame pertama sebelum diteruskan.
                gagal SEBELUM commit point dan Kind boleh failover → cooldown per akun+model
                (1m → 5m → 15m → 1h → 6h → 24h), coba akun/langkah berikutnya
                gagal SESUDAH commit point → kirim error SSE + [DONE], tidak ganti akun
                klien putus → request upstream dibatalkan dan slot dilepas
                header HTTP 200 + SSE dikirim bersama delta pertama (tanpa menambah latensi), atau setelah 3 dtk
                tanpa delta (lalu komentar `: ping` tiap 10 dtk); semua percobaan gagal sebelum header → JSON error dengan status HTTP dari Kind (§5.5);
                gagal sesudah header tapi sebelum commit point → error SSE + [DONE]
 9. ob-server   tulis tiap event sebagai chunk SSE OpenAI begitu datang; header X-OneBridge-Request-Id,
                -Provider, -Account-Id
10. ob-store    satu baris log (tanpa isi prompt) dikirim ke antrean penulis; event → dashboard live
```

### 5.9 Router

| Fitur | Perilaku |
|---|---|
| Penamaan model | `/v1`: `<provider>/<model>`, alias prefiks lama (`gsb/` → `gemini`, `fpi/` + `fp/` → `freepi`, `ofm/` → `free`, `cmc/` → `commandcode`), atau `combo:<nama>`. `/p/<provider>/v1`: id upstream tanpa prefiks. Alias lama gsb (`gsb/`, `google/`, `models/`, `vx/`, `vertex/`, `@think=`) tetap diterima di `/p/gemini`. |
| Strategi | `rotate` (default), `lru`, `fill-first` (dari gsb), `priority` (dari Command Code: prioritas tertinggi yang sehat dulu, round-robin di dalam prioritas yang sama), `sticky` (dari agyp, default `antigravity`): satu akun aktif per `group_name`; pindah hanya bila akun ≤ reserve, kuota habis, `expired`, atau `quarantined`, maks 2 pindah otomatis per jam per grup (anggaran habis → 429 + `Retry-After` sampai jam berikutnya); RateLimit/Upstream sesaat tidak memindah akun, request gagal ke klien atau ke langkah combo berikutnya. Per provider. Provider ber-concurrency 1 mencoba akun idle dulu (`try_acquire`) sebelum antre. **FreePi default `fill-first` dengan pinjam** (keputusan owner 2026-12-07): satu akun utama dipakai sampai kuotanya habis atau cooldown, baru pindah ke akun berikutnya (tanpa round-robin); bila akun utama sedang melayani request lain, request baru dilayani akun berikutnya yang idle untuk sementara tanpa memindah akun utama; semua akun sibuk → antre di akun yang paling cepat selesai (maks 30 dtk). FreePi: akun tanpa kredit berbayar diprioritaskan; model khusus kredit hanya ke akun yang punya kredit. |
| Gerbang per akun | RPM (token bucket) dan concurrency (semaphore dengan antrean). Default: gemini 24 RPM / 2 paralel dan freepi 1 paralel / antre 30 dtk (dari bridge lama); antigravity 1 paralel / antre maks 4 / 60 dtk + jeda minimal 1,5 dtk (`min_interval_ms`) + 20 RPM (§5.6.1); freecode 2 paralel, commandcode 4 paralel, dan free 4 paralel per upstream adalah kebijakan baru OneBridge yang belum divalidasi ke upstream. Semua bisa diubah dari Settings; gerbang = RPM + concurrency + `min_interval_ms`. |
| Cooldown | Per akun+model lewat bucket sintetis `sub:<model>`: 1 mnt → 5 mnt → 15 mnt → 1 j → 6 j → 24 j. Satu model habis tidak membekukan akun; cooldown akun-wide hanya untuk error auth/akun. Waktu reset dari upstream (`Retry-After`, `clears_at`) dipakai bila ada; untuk rate limit di-clamp maks 30 mnt, sedangkan reset kuota yang diketahui (`reset_at`) tidak di-clamp. Bila prompt yang sama macet di beberapa akun berturut-turut, kegagalan itu dikembalikan (stall tracker) supaya akun sehat tidak dihukum. |
| Failover | Hanya sebelum commit point (§5.8), yaitu sebelum byte jawaban pertama. Maksimal 3 percobaan total (akun pertama termasuk); tidak pernah melewati batas scope key. |
| Timeout | Per fase upstream, default yang bisa di-override per provider: connect 10 dtk, header 30 dtk, first-byte adaptif (2× TTFT p95 model itu dari log, clamp 10–60 dtk; lewat → batalkan dan failover), idle stream 120 dtk (heartbeat upstream mereset idle; gemini memakai nilai gsb). Langkah combo yang ditinggal dibatalkan dan ditunggu selesai sebelum langkah berikutnya. |
| Combo chain | Urutan model lintas provider (dari OFM). Langkah berikutnya dicoba hanya untuk `Kind` Quota, RateLimit, Capacity, Upstream. |
| Status akun | `active` (`ok`), `cooling`, `expired`, `exhausted`, `degraded`, `quarantined`, `paused` (`disabled`), `unknown`. Berubah → event. `quarantined` dari `Kind::Banned` hanya dibuka manual. |
| Snapshot | Daftar akun dan statusnya dibaca dari snapshot yang di-swap atomik (`arc-swap`); request tidak pernah mengunci daftar akun. |

9router-go memotong prefiks node sebelum memanggil upstream: `resolveModelEntry` membagi id di `/` pertama, `resolvePrefixProvider` memetakan prefiks ke provider node, dan `wireModelForNode` menghapus `<prefix>/` yang tersisa. Jadi node 9router yang diarahkan ke `/p/<provider>/v1` mengirim id tanpa prefiks, sesuai kontrak jalur kompatibel.

### 5.9.1 Latensi

Tujuan utama jalur request adalah latensi serendah mungkin tanpa melanggar pengaman akun. Aturan yang berlaku untuk semua provider:

| Aturan | Efek |
|---|---|
| Tidak ada panggilan jaringan, disk, atau refresh token di jalur request kecuali upstream itu sendiri (kuota, versi klien, token, katalog dari cache/snapshot) | Overhead OneBridge < 5 ms p95 |
| Koneksi HTTP/2 atau keep-alive yang sudah hangat per provider dan per `proxy_url`, DNS di-cache | Request pertama tidak membayar TCP + TLS (+ SOCKS) handshake |
| Reasoning dan konten diteruskan per chunk tanpa buffer; header dikirim bersama delta pertama | TTFT klien = TTFT upstream |
| Stream upstream berformat OpenAI (freepi, free, openai-compat) diteruskan apa adanya bila tidak ada yang perlu ditulis ulang; parse hanya bila perlu (rewrite model, cloaking tool, usage) | Tidak ada serialisasi ulang per token |
| Akun yang baru gagal atau cooldown dilewati dari snapshot, bukan dicoba dulu | Failover tidak membayar percobaan yang pasti gagal |
| Timeout first-byte adaptif (§5.9) | Upstream yang macet ditinggal cepat, bukan setelah 30 dtk |
| Pemilihan akun di antara akun setara (prioritas sama, sama-sama sehat) memakai TTFT EWMA terendah 1 jam terakhir sebagai pemecah seri, seperti `latency-based-routing` LiteLLM (hanya bila strategi menilai dua akun setara dan keduanya punya ukuran; `rotate`/`priority` tetap round-robin di dalam tier); `auto/*` memakai TTFT p50 di skornya | Akun lewat proxy lambat otomatis jarang dipilih |
| FreePi: iklan dilaporkan di latar untuk akun aktif sebelum `403 ads_required`; `fill-first` dengan pinjam akun idle | Tidak ada antrean atau putaran iklan di tengah request pada kasus normal |
| Klien di Mac (omp) memakai instance Mac; 9router memakai instance bbserver (diganti ADR 0008, 2026-12-10: satu instance di bbserver, omp lewat `/v1` publik) | Tidak ada lompatan tambahan Mac ⇄ bbserver untuk klien lokal |

Biaya latensi yang sengaja diterima demi keamanan akun: jeda 1,5 dtk antar request per akun dan 1 request per akun di `antigravity`, serta egress SOCKS lewat Mac untuk `antigravity` dan `freecode` di bbserver (satu round trip tambahan per koneksi baru, ditekan dengan koneksi yang tetap hangat).

Tidak dipakai: hedged request (mengirim satu prompt ke dua akun lalu memakai yang lebih cepat). Itu memotong latensi ekor tapi menggandakan pemakaian kuota dan terlihat seperti pooling di mata upstream.

### 5.10 Tugas latar

Satu penjadwal (task tokio) di dalam proses; tidak perlu message broker.

| Tugas | Interval | Pemilik |
|---|---|---|
| Refresh kuota akun aktif / lainnya | 1 mnt / 5 mnt (antigravity: hanya akun aktif per grup) | router lewat `Provider::quota` |
| Benchmark (`bench`) | harian 02:00, anggaran per provider (§5.16) | router |
| Hangatkan koneksi upstream (keep-alive) | Saat start, saat akun ditambah, lalu tiap 30 dtk selama ada trafik dalam 10 mnt terakhir; termasuk jalur SOCKS egress | router |
| Rotasi cookie Google | 9 mnt (60 dtk–1 jam), dua jalur sentinel + iframe SIDCC | `gemini` |
| Lapor impresi iklan FreePi | 10 mnt per akun dengan jitter (min 30 dtk); hanya akun `auto_ad=on` yang dipakai dalam 30 mnt terakhir | `freepi` |
| Refresh token OAuth | Di latar sebelum expiry untuk akun yang sedang dipakai (freecode 5 mnt sebelumnya, antigravity 10 mnt sebelumnya; hanya akun aktif per grup), single-flight per akun, jadi request tidak pernah menunggu refresh kecuali saat 401 reaktif; akun antigravity idle tidak di-refresh | `freecode`, `antigravity` |
| Probe model free lane | opt-in, default mati; manual atau interval yang disetel | `freelane` |
| Refresh katalog model (`catalog_sync`) + health sweep | 2 jam (round 6; sebelumnya 6 jam) + saat start dan saat akun ditambah; sweep 60 dtk setelah start dan setelah Sync catalog (§5.6.2). Sejak v0.1.25 `/v1/models` juga me-refresh katalog provider yang umurnya > 5 mnt di latar (seperti live catalog 9router) dan menjalankan sweep provider itu bila ada model baru; Gemini dan Antigravity tetap hanya lewat job 2 jam | router |
| Cek rilis baru (`update_check`, v0.1.26) | 6 jam + sekali 30 dtk setelah start; `GET /api/admin/update?refresh=1` paling sering 1×/60 dtk. Pasang dari dashboard: unduh, cek SHA256, snapshot DB, tukar binary, exit 75 lalu di-restart systemd/launchd; rollback setelah 3 start yang tidak sampai ready (`docs/specs/self-update.md`) | server |
| Cache kuota agy | 1 mnt untuk profil aktif, dilewati saat `agy` berjalan; profil lain hanya on-demand (tanpa rotasi profil di latar) | `ob-agy` |
| Rollup `usage_daily` dan hapus log > retensi (hanya hari UTC utuh sebelum batas retensi; baris dihitung ke `usage_daily` dalam transaksi yang sama sebelum dihapus) | harian 03:00 | `ob-store` |
| Snapshot `VACUUM INTO` + `quick_check` | harian 03:15 | `ob-store` |
| Kirim notifikasi Telegram | event-driven, dedupe 1 pesan per `event_key` per jam | worker notifikasi (M3) |

Jam tugas harian memakai zona `ONEBRIDGE_TZ` (default `Asia/Jayapura`). Setiap tugas punya timeout, jitter ±10%, satu eksekusi per akun pada satu waktu, dan hasilnya dicatat sebagai event. Tugas yang gagal tidak menghentikan tugas lain.

Notifikasi Telegram (M3) dipicu `acct:cooldown24h:<account_id>`, `quota:low:<account_id>:<bucket>`, `acct:tos_ban:<account_id>`, `acct:review:<account_id>`, `catalog:diff:<provider>` (ringkasan model baru/hilang), `pool:eta:<provider>` (pool habis ≤ 1 jam), `backup:failed`, dan `provider:down:<provider>`. `quota:low` dikirim saat bucket terendah ≤ 10% (setting). Worker mengirim `POST https://api.telegram.org/bot<token>/sendMessage` (`parse_mode: HTML`, timeout 5 dtk), maksimal 1 pesan per `event_key` per jam (`notification_state`), menghormati `429 retry_after`, dan menyensor path `/bot<token>/` di log. Bot token disegel; Settings punya input ter-masking dan tombol Test notification. Ambang `quota:low` disimpan di setting `telegram.quota_low_percent`. Status implementasi (2026-12-07): `pool:eta`, `backup:failed`, dan `provider:down` belum dikirim.

### 5.11 Penyimpanan (SQLite)

Satu file `onebridge.db`, mode WAL, satu thread penulis dan pool pembaca. Migrasi berupa file SQL tertanam, dijalankan berurutan saat start, hanya menambah (expand-then-contract).

| Tabel | Isi utama |
|---|---|
| `accounts` | `id`, `provider`, `name`, `label`, `group_name`, `plan`, `priority`, `disabled`, `status`, `status_reason`, `proxy_url`, `secret` (tersegel), `meta` (JSON: identitas upstream seperti email Google atau FreePi `user_id`, `project_id` antigravity, `linked_to_agy`, `auto_ad`, identitas klien FreePi), `last_used_at`; unik `(provider, name)` dan unik per identitas upstream, jadi login ulang memperbarui baris yang sama |
| `account_models` | `account_id`, `model`, `alias` (pilihan model per akun, dari Command Code) |
| `quota_buckets` | `account_id`, `bucket` (`5h`, `week`, `credits`, `hour`, `day`), `group`, `remaining`, `total`, `reset_at`, `synthetic`, `fetched_at` |
| `models` | `provider`, `id`, `display`, `context`, `caps` (JSON, nilai `unknown` diperbolehkan; juga flag provider seperti FreePi `free_unlimited`/`requires_credits` dan hasil probe free lane), `state` (`new`/`active`/`gone`), `first_seen_at`, `last_seen_at`, `missed_syncs` |
| `model_overrides` | `provider`, `id`, `display`, `context`, `caps` (override manual dari dashboard) |
| `aliases` | `kind` (`model`/`prefix`), `provider` (null untuk prefiks global), `from`, `to`, `source` (`seed`/`user`) |
| `provider_instances` | `id`, `kind` (`openai-compat`), `base_url`, `auth_kind`, `auth_header` (untuk header kustom), `secret` (tersegel), `headers` (JSON), `model_source`, `mode` (`passthrough`/`strict`), `egress`, `rpm`, `concurrency`, `disabled` |
| `combos` | `name`, `steps` (JSON) |
| `api_keys` | `id`, `name`, `hash` (SHA-256), `scopes` (JSON, mis. `["pool","mcp"]`), `scope_ref`, `last_used_at`, `revoked_at` |
| `requests` | `id`, `ts`, `key_id`, `model` (diminta), `served_model`, `provider`, `account_id` (null untuk provider tanpa akun), `prompt_id`, `prompt_version`, `status`, `error_code`, `ttft_ms`, `duration_ms`, `tokens_in`, `tokens_out`, `tokens_cached`, `tokens_reasoning`, `failovers`; indeks `ts`, `(provider, ts)` |
| `usage_daily` | rollup per hari × provider × model untuk heatmap dan tren |
| `events` | `ts`, `level`, `kind`, `provider`, `account_id`, `request_id`, `message`, `data` |
| `settings` | setting yang bisa diubah dari dashboard (strategi, RPM, auto-ad, mode provider, reserve agy, retensi, Telegram, R2); nilai rahasia disegel. Installation id freecode ada di `accounts.meta.installation`, bukan di sini |
| `peers` | `id`, `name`, `url`, `admin_key_enc`, `cf_client_id_enc`, `cf_client_secret_enc`, `last_seen_at`, `status` |
| `notification_state` | `event_key`, `last_sent_at` |
| `auto_profiles` | `name`, `caps_required` (JSON), `min_context`, `providers_allow`, `providers_deny`, `weights` (JSON), `enabled` |
| `bench_runs` | `id`, `ts`, `provider`, `model`, `scores` (JSON per kategori), `total`, `ttft_ms`, `tok_s`, `tokens`, `error` |
| `system_prompts` | `id`, `target_kind` (`model`/`combo`/`auto`/`provider`), `target`, `mode` (`prepend`/`append`/`replace`), `text`, `enabled`, `version`, `updated_at` |

Log request dikirim lewat channel ber-batas ke satu thread penulis yang menulis per batch (maks 1 dtk atau 500 baris per transaksi). Kalau channel penuh, baris dibuang dan dihitung; inference tidak pernah menunggu disk.

Backup: task `ob-store` pukul 03:15 menjalankan `VACUUM INTO '<file>.tmp'` ke file baru, `PRAGMA quick_check`, lalu rename atomik ke `~/.onebridge/backups/onebridge-YYYYMMDD.db` (`0600`). `VACUUM INTO` membaca snapshot konsisten tanpa mengubah DB sumber, jadi penulis log batch di WAL tetap jalan. Retensi lokal 7 snapshot; upload opsional ke R2 lewat S3 API (`https://<ACCOUNT_ID>.r2.cloudflarestorage.com`, region `auto`) dengan token tulis-objek minimum, retensi 30 hari lewat R2 Object Lifecycles. `onebridge key export` menulis kunci master ke file 0600; jangan pernah unggah kunci polos ke R2.

### 5.12 Konfigurasi dan siklus hidup

- Urutan prioritas: flag CLI > environment > `~/.onebridge/config.env` > tabel `settings` > default. Nilai yang disetel lewat CLI/env/config tampil terkunci di dashboard; sisanya diubah dari dashboard dan disimpan di `settings`. Tabel `settings` tidak pernah dipakai untuk `ONEBRIDGE_ADMIN_KEY`, `ONEBRIDGE_MASTER_KEY_FILE`, `ONEBRIDGE_BROWSER_LOGIN`, `ONEBRIDGE_CF_ACCESS_*`, `ONEBRIDGE_HOST`, `ONEBRIDGE_PORT`, `ONEBRIDGE_HOME`, dan API admin menolak membaca/menulis key itu.
- Variabel utama: `ONEBRIDGE_HOME`, `ONEBRIDGE_HOST` (default `127.0.0.1`), `ONEBRIDGE_PORT` (`20140`), `ONEBRIDGE_ADMIN_KEY`, `ONEBRIDGE_MASTER_KEY_FILE`, `ONEBRIDGE_PROVIDERS` (provider yang aktif di mesin ini; default semua provider bawaan kecuali `antigravity`), `ONEBRIDGE_TZ`, `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_ID`/`_SECRET`, `ONEBRIDGE_EGRESS_<PROVIDER>` (proxy keluar per provider), `ONEBRIDGE_CF_ACCESS_AUD` + `ONEBRIDGE_CF_ACCESS_TEAM` (validasi JWT Access dashboard terhadap `https://<team>.cloudflareaccess.com/cdn-cgi/access/certs`; harus diset berdua atau tidak sama sekali, satu saja = start gagal), `ONEBRIDGE_R2_ACCOUNT_ID`/`ONEBRIDGE_R2_BUCKET`/`ONEBRIDGE_R2_ACCESS_KEY_ID`/`ONEBRIDGE_R2_SECRET_ACCESS_KEY` (backup), `ONEBRIDGE_RECORD_DIR` (mode rekam fixture).
- Start: baca config → ambil lock folder → buka DB + migrasi → muat kunci master → bangun provider yang aktif → hangatkan koneksi → router → jobs → HTTP. Gagal di langkah mana pun = keluar dengan pesan yang menyebut langkahnya.
- Stop (SIGTERM): berhenti menerima request, tunggu stream berjalan maks 30 dtk, hentikan jobs, flush antrean log, tutup DB.
- `onebridge key export` mengekspor kunci master ke file 0600; `onebridge doctor` menjalankan langkah start tanpa membuka port, probe tiap akun, cek agy, dan cek umur backup terakhir (`< 26 j` OK, `26–48 j` WARN, `> 48 j` atau gagal FAIL).

### 5.13 Build dan rilis

| Perintah | Isi |
|---|---|
| `make web` | `bun install && bun run build` di `web/`, hasil ke `crates/ob-server/webui/dist` |
| `make check` | `make web` dulu (dashboard tertanam butuh `webui/dist`), lalu `cargo fmt --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, `bun run typecheck && bun run lint && bun run test` di `web/` |
| `make build` | `cargo build --release` (LTO penuh, `codegen-units = 1`), satu file `onebridge` |
| `make release` | GitHub Actions dengan runner asli: `x86_64-unknown-linux-gnu` dan `aarch64-apple-darwin` + checksum (aarch64 Linux dihapus 2026-12-07: tidak ada host yang memakainya dan runner Arm hosted tidak tersedia untuk repo private). Build Linux dari Mac lewat `cargo-zigbuild` hanya untuk uji cepat |
| `make deploy-bbserver` | Unduh artefak + `SHA256SUMS` ke `~/apps/onebridge/`, verifikasi `sha256sum -c`, simpan `onebridge.prev` + snapshot `VACUUM INTO`, tukar atomik `mv -f`, lalu `sudo systemctl restart onebridge.service`. Poll `/readyz` tiap 1 dtk maks 30 dtk; bila gagal, `mv -f onebridge.prev onebridge` + restart + `journalctl -n 50`, exit non-nol. |
| `make deploy-mac` | Alur unduh dan `shasum -a 256 -c` sama; tukar biner atomik, restart `launchctl kickstart -kp gui/$(id -u)/dev.onebridge`; poll `/readyz` 1 dtk maks 30 dtk, gagal → pulihkan `onebridge.prev` dan kickstart ulang. |

`mv -f` pada direktori yang sama adalah `rename(2)`, jadi proses yang berjalan tidak kena `ETXTBSY`. Unit `onebridge.service` memakai `Restart=on-failure` dan `TimeoutStopSec=35s`; LaunchAgent memakai `KeepAlive` (`SuccessfulExit: false`) dan `ExitTimeOut` ≥ 35 dtk, lebih panjang dari drain SIGTERM 30 dtk (§5.12). Rollback biner aman karena migrasi SQLite expand-only (§5.11). `/readyz` hanya mengecek proses siap melayani, bukan kesehatan provider/akun, jadi akun yang sedang cooldown tidak memicu rollback deploy.

BoringSSL (dipakai `wreq`) butuh `cmake` dan compiler C/C++ saat build; dicatat di README dan image CI. CI menjalankan `make check` di setiap PR.

### 5.14 Strategi tes

| Lapisan | Cara |
|---|---|
| Provider | Upstream palsu (server axum di tes) yang memutar ulang rekaman trafik asli yang sudah disensor, termasuk fixture NDJSON Command Code dan kasus FreePi (iklan, reset session, capacity, antre 429). |
| Kesetaraan dengan bridge lama | Harness yang mengirim request yang sama ke bridge lama dan ke OneBridge di depan upstream palsu yang sama, lalu membandingkan event yang keluar. Wajib lulus sebelum bridge lama dimatikan. |
| Kontrak provider | `ob_core::testkit::contract(&provider)` untuk setiap provider: urutan event, pemetaan error, pembatalan saat stream di-drop. |
| Router | Provider palsu di memori: failover sebelum/sesudah delta konten, combo, cooldown per model, scope key, prioritas, antrean concurrency. |
| agy | Ke-100 test case agyp ditulis ulang; keyring dan `agy` dipalsukan. |
| API | Golden test (`insta`) bentuk JSON dan SSE OpenAI, termasuk error envelope. |
| Performa | Benchmark tetap di `benches/`: overhead TTFT, throughput event/dtk, RAM, dengan upstream palsu. Regresi > 20% gagal di CI. |
| Mode rekam | Flag `--record-fixtures <dir>` atau `ONEBRIDGE_RECORD_DIR` (default mati) menyadap transport `ob-core::http` (reqwest dan wreq): method, path, header, body, status, header respons, potongan stream + `delay_ms`. Redaksi in-memory fail-closed sebelum tulis (auth, cookie, token, query sensitif, PII; scan akhir terhadap rahasia aktif → batal tulis). Replay di `ob_core::testkit` mencocokkan method/path/kunci body tanpa header auth atau timestamp. |
| Keamanan dan konkurensi | Scope key, SSRF (`image_url` + redirect), lease cache sesi paralel, golden error SSE sesudah header (`[DONE]`), commit point reasoning, penolakan lokal tidak dihitung usage; pengaman `antigravity` (1 in-flight, jeda, batas pindah akun, `TOS_VIOLATION` → `quarantined`, egress mati → tolak); FreePi multi-akun (dua akun paralel, reset session satu akun tidak menyentuh akun lain, cakupan cooldown per kode); alur login (percobaan kedua → 409, rahasia tidak sampai frontend, dedupe identitas). Semua masuk `make check`. |
| Live | Tes dengan akun asli di balik fitur cargo `live`; dijalankan manual, tidak di CI. |
| Dashboard | Vitest untuk logika, Playwright klik semua halaman di ukuran desktop dan HP. |

### 5.15 Pola produksi yang dipakai dan yang tidak

| Dipakai | Alasan |
|---|---|
| Timeout per fase di setiap panggilan upstream, retry terbatas hanya sebelum commit point (§5.8) | Upstream sering lambat atau 5xx; request yang sudah mengalir tidak boleh diulang |
| Rate limit dan concurrency gate per akun dengan antrean | FreePi 1 request per akun, Gemini dibatasi RPM; mencegah ban |
| Cooldown bertingkat per akun+model (fungsi circuit breaker) | Model yang rusak tidak dicoba terus-menerus tanpa membekukan akun |
| Enkripsi kredensial di DB, kunci di luar DB | Cookie Google dan token = akses penuh ke akun |
| Semua endpoint diautentikasi; admin terpisah dari API key | Dashboard bisa menghapus akun |
| Log terstruktur `tracing` dengan request id | Satu id menyambungkan header, log, dan baris di halaman Logs |
| Migrasi bergantian dengan service lama + jalur rollback (§9) | Dipakai setiap hari oleh omp dan 9router |
| Backup `VACUUM INTO` + `quick_check` + retensi R2 | Snapshot konsisten tanpa menghentikan penulis WAL |
| Deploy `mv` atomik + rollback otomatis dari `/readyz` | Rilis tanpa platform tambahan dan tanpa rollback manual |
| Cloudflare Access untuk dashboard; `/v1` tetap loopback | Hanya dashboard yang perlu dijangkau dari luar |

Tidak dipakai: microservices, message broker, CQRS, event sourcing, OpenTelemetry, DI container, Postgres. Satu proses, satu pemilik, volume kecil; SQLite cukup.

### 5.16 Routing cerdas, benchmark, ramalan kuota, dan system prompt

Fitur ini berdiri di atas katalog dinamis (§5.6.2) dan log request (§5.11), jadi bekerja untuk model dan provider yang belum ada hari ini.

**Model `auto/*`.** Profil auto adalah data (tabel `auto_profiles`), diisi seed `auto/fast`, `auto/coding`, `auto/vision`, `auto/reasoning`, dan bisa ditambah dari dashboard. Satu profil berisi kemampuan wajib (`tools`, `vision`, `reasoning`, konteks minimum), provider yang boleh/dilarang, dan bobot skor. Saat request masuk, router mengambil model `active` (atau `new` yang sudah punya skor benchmark) yang memenuhi syarat dan punya akun siap, lalu mengurutkan menurut skor = success rate 24 jam × bobot + TTFT p50 × bobot + skor benchmark × bobot. Tiga teratas menjadi rantai fallback seperti combo. Kandidat dihitung ulang dari snapshot tiap 60 dtk, bukan per request. Model yang dipilih dikirim balik di header `x-onebridge-model` dan dicatat di log. `auto/*` muncul di `/v1/models`. Tiap suku skor dinormalisasi ke 0–1 supaya bobot sebanding: success rate apa adanya, kecepatan `1 / (1 + TTFT p50 dalam detik)`, skor benchmark / 100; metrik yang belum terukur bernilai 0, jadi model yang belum pernah diukur tidak mengalahkan model sehat yang terukur.

**Benchmark terjadwal.** Job `bench` (default 02:00) menguji model yang `new` atau belum diuji 7 hari dengan suite kecil yang dinilai skrip, bukan LLM: tool call sesuai skema, output JSON valid, perbaikan kode dengan tes deterministik, aritmetika bertahap, kepatuhan instruksi format. Hasil: skor 0–100 per kategori + total, TTFT, tok/s, token terpakai, disimpan di `bench_runs`. Anggaran per provider per malam (default 20 request, bisa 0 untuk provider yang kuotanya mahal) dan concurrency 1 per provider, supaya benchmark tidak memakan kuota kerja. Bisa dijalankan manual dari Models atau MCP `bench_run`.

**Notifikasi model baru.** Setiap `catalog_sync` yang menemukan model `new` atau `gone` mengirim satu ringkasan Telegram per sync (bukan satu pesan per model) dan menandai badge di Models. Dedupe lewat `notification_state` seperti notifikasi lain.

**Ramalan kuota.** Untuk tiap bucket kuota, laju pemakaian dihitung dengan rata-rata bergerak eksponensial dari 60 menit terakhir, lalu diproyeksikan ke waktu habis (`eta_exhausted`). Bila akun diperkirakan habis sebelum reset dan dalam ≤ 15 menit, router menurunkan prioritasnya (drain halus) sehingga request baru pindah ke akun lain sebelum kena limit keras. Bila seluruh pool satu provider diperkirakan habis dalam ≤ 1 jam, Telegram mengirim peringatan. Kartu akun menampilkan "habis ±14:20". Perhitungan di memori; tidak menambah tulis ke disk di jalur panas.

**Custom system prompt per model.** Owner bisa menulis system prompt untuk satu model, satu combo, satu profil `auto/*`, atau semua model satu provider (tabel `system_prompts`: `target_kind`, `target`, `mode`, `text`, `enabled`, `updated_at`). Prioritas per percobaan: prompt untuk model tujuan percobaan itu; bila tidak ada, prompt untuk combo/auto yang diminta klien; bila tidak ada, prompt provider model tujuan. Mode: `prepend` (default, ditaruh sebelum system prompt klien), `append`, atau `replace`. Variabel `{{date}}`, `{{model}}`, `{{provider}}` diganti saat request. Prompt diterapkan setelah resolusi model dan sebelum provider, untuk setiap percobaan: jika combo atau failover pindah ke model lain, prompt model tujuan yang dipakai. Untuk Responses API prompt masuk ke `instructions`; untuk upstream tanpa peran system (mis. Gemini Web) provider menaruhnya di awal giliran user. Maks 8 KB per prompt. Log hanya mencatat id dan versi prompt, bukan isinya. Diubah dari dashboard (Models → System prompt), dibaca agent lewat MCP `models` (`has_system_prompt`), tidak bisa diubah lewat MCP. Status implementasi (2026-12-07): prompt diterapkan sekali sebelum routing; untuk combo/auto, prompt milik model langkah yang melayani setelah failover belum diterapkan ulang (celah terbuka, `docs/behavior/server.md`).

### 5.17 Keputusan yang dicatat sebagai ADR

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
| `GET` | `/health`, `/readyz` | Liveness. `readyz` = proses siap melayani: DB terbuka, router terbangun, HTTP menerima koneksi. Tidak mengecek kesehatan provider/akun. |
| `GET` | `/v1/models` | Semua model, id kanonik berprefiks provider: `gemini/…`, `freecode/…`, `freepi/…`, `free/…`, `commandcode/…`, `antigravity/…`, `combo:…`. Alias lama diterima untuk request, tidak dipublikasikan ganda. |
| `POST` | `/v1/chat/completions` | JSON dan SSE, semua provider |
| `POST` | `/v1/responses` | Native untuk gemini; provider lain lewat adapter Responses → Chat |
| `POST` | `/v1/images/generations`, `/v1/videos/generations`; `GET /v1/media/<id>` | Hanya gemini |
| `POST` | `/mcp` | Server MCP OneBridge (Streamable HTTP): tool baca, tool ubah, dan tool generatif untuk agent; lihat §6.2 |
| `*` | `/p/<provider>/v1/*` | **Jalur kompatibel**: id model tanpa prefiks, perilaku sama dengan bridge lama. Hanya rute `/v1`; rute gsb di luar itu (`/responses`, `/mcp`, `/v1/media`, `/ui`) tidak dipetakan, padanannya ada di `/v1` OneBridge. 9router memotong prefiks node sebelum memanggil upstream, jadi cukup ganti base URL node ke sini. |
| `*` | `/api/admin/*` | Dipakai dashboard; admin key/sesi (loopback tanpa header Cloudflare bebas, §8). Termasuk rute login `/api/admin/login/*`, `/api/admin/accounts/import`, `/api/admin/capabilities` (§5.6.3). `GET /api/admin/stream` = SSE untuk event, status akun, dan live tail log. `GET/POST/DELETE /api/admin/peers/*` dan SSE `/api/admin/peers/{id}/stream` mem-proxy ke instance peer. |

Error selalu envelope OpenAI `{"error":{"message","type","code"}}`; kode upstream (`ads_required`, `hourly_ceiling`, `model_at_capacity`, kuota Gemini, error Command Code) diteruskan di `code` dan dicatat di log. Field `code` selalu diisi OneBridge; di bridge lama sebagian error hanya punya `message`/`type`, jadi ini tambahan, bukan paritas.

Aturan bersama semua rute:

- `/v1/media/<id>` butuh API key, cookie sesi admin, atau URL bertanda tangan (`?exp=<unix>&sig=<HMAC-SHA256>`, kunci diturunkan dari kunci master, umur maks 1 jam); API key di query string (`?key=`) ditolak; tidak ada `Access-Control-Allow-Origin: *`.
- POST dari browser lintas situs (`Sec-Fetch-Site: cross-site`) dan `Content-Type` selain `application/json` ditolak juga di `/v1` dan `/p/*`, bukan hanya `/api/admin`.
- MCP mengembalikan HTTP 401 untuk key salah dan mempertahankan status upstream (401/403/429) di hasil tool.
- Stream OpenAI memakai `reasoning_content` untuk reasoning; `usage` dikirim di chunk terakhir terpisah dengan `choices: []`.
- `n != 1`, serta `response_format` atau `stop` yang tidak didukung provider → 400 `unsupported_input` untuk semua provider; adapter Responses memakai batas jawaban yang sama (`max_tokens`, `stop`, `json_object`).

### 6.1 Kompatibilitas model id

Tabel ini potret id yang dipakai omp dan 9router-go per 2026-12-06, beserta id OneBridge. Ini data uji migrasi M5 (setiap baris harus resolve), bukan daftar yang dikodekan: katalog sebenarnya dinamis (§5.6.2). Baris yang tidak menyebut OneBridge tetap di 9router atau omp.

| current id | served by | used by | OneBridge id |
|---|---|---|---|
| `gsb/gemini-4-carbon` | gsb | omp `hack`/`POWER-1`/`POWER-2`, 9router `OMP` | `gemini/gemini-4-carbon` (alias `/v1`: `gsb/`) |
| `gsb/gemini-4-neon` | gsb | omp `POWER-2`, 9router `putra` | `gemini/gemini-4-neon` (alias `/v1`: `gsb/`) |
| `gsb/gemini-4-hydrogen` | gsb | 9router `kv.customModels`, `LAYOUT` | `gemini/gemini-4-hydrogen` (alias `/v1`: `gsb/`) |
| `gsb/gemini-adapts-to-your-needs` | gsb | 9router `LAYOUT`; disabled di `gsb` | `gemini/gemini-adapts-to-your-needs` (alias `gemini-auto`) |
| `gsb/` lain, `google/`, `models/`, `vx/`, `vertex/` | gsb | katalog dan fallback gsb | `gemini/<model>`; semua prefiks diterima di `/p/gemini` |
| `deepseek-v4.1-flash`, `glm-5.3-flash`, `particle` (omp langsung) | freepi | omp `default`/`POWER-2`, extension `glm-model-prompt` | `freepi/<model>`; omp tetap memakai id polos lewat base URL `/p/freepi/v1` |
| `fpi/deepseek-v4.1-flash`, `fpi/glm-5.3-flash` | freepi | 9router `OMP`, `BMJ` | `freepi/<model>` (alias `/v1`: `fpi/`) |
| `fp/deepseek-v4.1-flash`, `fp/deepseek-v4-flash`, `fp/glm-5.3-flash`, `fp/qwen3.7-flash` | freepi | 9router legacy `BMJ`/`agentku` | `freepi/<model>` (alias `/v1`: `fp/`) |
| 25 model dinamis FreePi (`abliterated-*`, `deepseek-*`, `qwen*`, `glm-*`, dst.) | freepi | omp cache, `usageHistory` | `freepi/<model>` dari `GET /v1/models` |
| `freecode/gemini-neon`, `freecode/deepseek-v4.1-flash-free`, `freecode/free`, `freecode/deepseek-4.1-flash-10-17` | freecode | 9router legacy (node sudah dihapus) | `freecode/<model>`; alias builtin `deepseek-4.1-flash-10-17` → `free` |
| `ofm/moonshotai/kimi-k3.1-pro` + 23 `sealIds` lain | OFM EAC | 9router `ofm`, OFM stats | **tidak dilayani**; EAC di luar §3 |
| `ofm/opencode/big-pickle`, `ofm/opencode/flint-40b-free`, `ofm/opencode/hy4-flash-free`, `ofm/opencode/iceman-free`, `ofm/nvidia/*:free`, `ofm/kilo-auto/free` | OFM free lane | 9router `kv.customModels`, usage | `free/<model>` (alias `/v1`: `ofm/`) |
| `ofm/combo:recommended-free` | OFM | 9router (disabled) | `combo:recommended-free` |
| `agcpy/gemini-4-hydrogen-high`, `ag/gemini-4-hydrogen-high` | 9router `agy-acp` / `antigravity` | omp `SUPER-1`/`SUPER-2`/`hack` (historis) | `antigravity/<model>` (alias `/v1`: `ag/`, `agcpy/`); provider `antigravity`, §5.6 |
| `commandcode/z-ai/glm-5.3-flash`, `commandcode/deepseek/deepseek-v4-pro`, `commandcode/google/gemini-3.1-flash-lite` | commandcode | omp provider bawaan | `commandcode/<model>` |
| `commandcode/thinkingmachines/inkling-2-small:free`, `commandcode/stealth/glyph-cluster:free` | commandcode | omp provider bawaan, 9router `cmc` | `commandcode/<model>`; `:` dipertahankan |
| `cmc/deepseek/deepseek-v4.1-flash`, `cmc/z-ai/glm-5.3-flash`, `cmc/*` (±73–113 model) | commandcode | 9router `cmc` | `commandcode/<model>` (alias `/v1`: `cmc/`) |
| `hms/*`, `bansos/*`, `zen/*`, `inferway/*`, `oneai/*`, `numes/*`, `nvidia-nim/*`, `fenrir/*`, `openai-codex/*` | 9router / omp langsung | omp, 9router | tidak berubah; tetap di 9router/omp |
| `xpl/*`, `sophea/*` | node 9router sudah dihapus | omp masih menunjuk `xpl` | tidak dilayani; perbaiki config omp |

9router-go memotong prefiks sebelum upstream: `resolveModelEntry` membagi id di `/` pertama, `resolvePrefixProvider` memetakan prefiks node ke provider, dan `wireModelForNode` menghapus `<prefix>/` yang tersisa. Karena itu klien 9router tidak berubah: base URL node cukup diarahkan ke `/p/<provider>/v1`, dan id yang tersimpan (`gsb/...`, `fpi/...`, `fp/...`, `ofm/...`, `cmc/...`) tetap sama. Alias `/v1` (`gsb/`, `fpi/`, `fp/`, `ofm/`, `cmc/`) hanya untuk klien yang memanggil OneBridge langsung; 9router tidak pernah mengirim prefiksnya.

`cmc` dan `fp` adalah alias registry 9router; `gsb`, `fpi`, dan `ofm` adalah prefiks provider node. `agcpy` dan `ag` dulu alias registry 9router untuk `agy-acp`/`antigravity` (koneksinya sudah dihapus); di OneBridge keduanya prefiks alias ke provider `antigravity`. omp membuang suffix thinking `:max`, `:xhigh`, `:high`, `:medium`, `:low` sebelum request; `:free` adalah bagian id dan tidak boleh dipotong.

`freecode/gemini-neon` dan `freecode/deepseek-v4.1-flash-free` adalah alias lama pada node 9router yang sudah dihapus, bukan alias OneBridge; yang dipertahankan hanya alias builtin `deepseek-4.1-flash-10-17` → `free`.

Model EAC: 24 `sealIds` OFM (termasuk `moonshotai/kimi-k3.1-pro`) tidak dibawa. Setelah `ofm` dimatikan di M5, model itu hilang; klien yang memakainya harus pindah provider. Ini konsekuensi sadar dari §3.

### 6.2 Server MCP

Agent (Claude Code, omp, agy) memakai OneBridge lewat MCP untuk mencari web, membaca status, dan menjalankan tugas admin ringan tanpa membuka dashboard. Transport Streamable HTTP lewat `rmcp`, satu endpoint `/mcp`, loopback-only seperti `/v1` (§13.8). Instance Mac bisa meneruskan tool ke instance bbserver lewat peer (§7); setiap tool baca menerima argumen opsional `peer`. Status implementasi (2026-12-07): argumen `peer` ada di `status`, `quota`, `models`, `logs`, `usage`; `test_model`, `web_search`, dan `agy_status` selalu lokal.

Prinsip: sedikit tool yang dalam (satu tool dengan filter, bukan satu tool per filter); setiap tool diberi anotasi MCP (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) supaya klien bisa meminta konfirmasi untuk tool yang mengubah; output dibatasi (maks 100 baris, teks ringkas plus `structuredContent` JSON) dan tidak pernah memuat token, cookie, key, atau isi prompt.

| Tool | Jenis | Isi |
|---|---|---|
| `web_search` | baca, open world | Grounding Gemini: jawaban + sumber (paritas gsb) |
| `status` | baca | Ringkasan provider, akun per status, error 24 jam, peer; filter `provider` |
| `quota` | baca | Bucket kuota per akun, reset berikutnya, akun yang di bawah reserve; filter `provider`, `label`, `account` |
| `models` | baca | Cari katalog dinamis (§5.6.2): `query`, `provider`, `capability`, `state` (`new`/`active`/`gone`); TTFT p50 dan success rate 24 jam |
| `logs` | baca | Metadata request (bukan prompt): filter `model`, `provider`, `status`, `key`, `since`; kejadian failover per request |
| `usage` | baca | Token dan request per provider/model/key untuk `24h`/`7d`/`30d` |
| `test_model` | baca, open world | Kirim prompt pendek ke satu model (atau `combo:`), balikan TTFT, tok/s, akun yang melayani, potongan jawaban. Memakai kuota, jadi dibatasi 10/menit per key |
| `generate_image`, `generate_video` | open world | Media Gemini; balikan URL `/v1/media/<id>` |
| `account_action` | ubah | `pause`, `resume`, `probe`, `refresh_quota`, `set_priority` untuk satu akun atau satu label. Tidak bisa menghapus akun |
| `catalog_sync` | ubah, idempoten | Jalankan sync katalog untuk satu provider atau semua; balikan model `new` dan `gone` |
| `combo_upsert` | ubah, idempoten | Buat atau ubah combo; menolak model yang tidak ada di katalog kecuali `force` |
| `bench_run` | ubah, open world | Jalankan benchmark untuk satu model atau provider dalam batas anggaran §5.16; balikan skor |
| `agy_status` | baca | Daftar profil agy, kuota, dan rekomendasi akun terbaik tanpa pindah; hanya di instance yang menjalankan `ob-agy` (Mac) |
| `agy_use` | ubah | Pindah ke `<target>` atau ke rekomendasi; ditolak saat `agy` berjalan kecuali `force` |

Yang sengaja tidak ada di MCP: hapus akun, baca atau ekspor kredensial, buat atau cabut API key, login akun (tool membalas tautan halaman login dashboard), ubah settings keamanan. Itu hanya lewat dashboard.

Auth dan audit: API key dengan scope `mcp` hanya melihat tool baca dan open world; scope `mcp:admin` juga melihat tool ubah (daftar tool difilter per key, bukan ditolak setelah dipanggil). Setiap tool ubah menulis event `mcp.<tool>` dengan id key dan argumen tanpa rahasia. Rate limit per key: 60 panggilan/menit, `test_model` dan media lebih ketat.

## 7. Dashboard

Satu SPA di `/ui`. Gaya: modern, bersih, sudut membulat, animasi halus, tanpa heading dan subtext yang tidak perlu, versi mobile wajib.

Desain: `design/onebridge-dashboard.fig` (Pairdraw). Page **v2 — Modern** adalah arah yang dipakai: dark mode (`#09090B`, panel `#111113` sudut 22 px), layout bento, angka besar Geist, grafik area halus bergradien dengan tooltip hover, bar kuota bersegmen, aksen lime `#D4FF3A` untuk aksi utama dan item aktif; warna lain hanya untuk status dan identitas provider. Semua tujuh halaman ada dalam versi desktop (1440×1024) dan mobile (390×844):

| Halaman | Desktop | Mobile |
|---|---|---|
| Overview | Grafik request, Needs attention, provider, activity | Kartu ringkas + drawer navigasi terbuka |
| Providers | Kartu per provider (status, statistik, akun siap, setting khusus, endpoint `/p/<provider>/v1`, Test/Configure) + kartu urutan failover + tombol **Add provider** (form instance `openai-compat`, §5.6.2) | Daftar kartu provider dengan toggle |
| Accounts | Grid kartu akun (4 kolom; logo, status, provider · grup, bar kuota, reset, ramalan habis, Log in, checkbox untuk aksi bulk) dengan toolbar bulk mengambang, dialog Add account (Login with Google untuk Gemini dan Antigravity, Sign in with GitHub untuk FreePi, §5.6.3); kartu FreePi menampilkan `@handle`, tier/lane, kredit, slot in-flight, hitung mundur cooldown + kode error, kedaluwarsa token, toggle auto-ad, Reset session | Kartu akun dengan bar kuota dan tombol Log in |
| Models | Katalog dinamis (konteks, kemampuan atau `unknown`, TTFT, skor benchmark, status, Test; penanda **New** dan **Gone**; editor profil `auto/*`; editor **System prompt** per model/combo/auto/provider; tab provider dibangun dari data, bukan tetap), Sync catalog, override kemampuan, panel test, editor combo | Daftar model dengan status dan Test |
| Logs | Tabel request live tail + panel detail dengan timeline failover | Daftar request dengan kode status |
| Usage | KPI, heatmap token per hari, porsi per provider, token harian bertumpuk, performa per model | KPI 2×2, heatmap 16 minggu, porsi per provider |
| Settings | API keys, server (bind, port, admin key, master key), egress per provider, retensi, import dari bridge lama, peers, Telegram, R2, System + `doctor` | API keys, server, retensi, peers, backup |

Sidebar (desktop dan drawer mobile) berbentuk jalur rute, sesuai tema bridge: kartu **live pulse** (req/menit, TTFT, sparkline, endpoint siap salin), menu dikelompokkan Monitor (Overview, Logs, Usage) · Manage (Providers, Accounts, Models) · System (Settings) dengan tiap menu sebagai titik di satu garis dan titik aktif menyala lime, angka kecil di kanan (log per menit, provider sehat, akun bermasalah, jumlah model), **dock upstream** berisi logo tiap provider dengan titik status, dan pilihan host dari daftar peer (default Mac / bbserver).

Ikon provider memakai logo asli aplikasinya: Gemini, FreePi, freecode, Antigravity untuk agy, dan gabungan OpenCode + Kilo untuk Free lane. Board **Brand logos** di bagian Brand menyimpan logo itu sebagai komponen. Command Code sudah masuk desain sebagai provider keenam (aksen `#FB923C`). Page v2 disusun per bagian berlabel: Brand, Desktop · 1440 (dua baris: Overview, Accounts, Providers, Models / Models — System prompt, Logs, Usage, Settings), Dialogs, dan Mobile · 390. Bagian Dialogs berisi Add account, dialog **Add provider** (`openai-compat`), dan dialog **Edit auto profile**; **Models — System prompt** ada di baris Desktop kedua (panel model dengan tab Test / System prompt / Bench); Models juga punya tab Auto dan badge NEW, kartu akun menampilkan ramalan habis. Belum ada di desain: status Gone, isi tab Bench, editor alias, langkah Login with Google di dialog Add account (menunggu jendela Chrome; dari dashboard remote: buka dari Mac atau tempel cookie), langkah Sign in with GitHub FreePi (kode konfirmasi, buka/salin tautan, menunggu), dan isi kartu FreePi multi-akun; provider instance tanpa logo memakai inisial di chip netral. Page **v1 — Light** adalah draf pertama, disimpan untuk pembanding.

| Halaman | Isi |
|---|---|
| **Overview** | Status tiap provider (sehat/terbatas/mati), total request & token hari ini, error rate, akun yang hampir habis kuota, kejadian terakhir (ads dilaporkan, failover, cookie rotate gagal, backup gagal) |
| **Providers** | Kartu per provider: on/off, base URL kompatibel siap salin, model aktif, setting khusus (auto-ad FreePi, strategi pool Gemini, plan dan prioritas Command Code, egress proxy) |
| **Accounts** | Satu grid kartu untuk semua akun lintas provider termasuk agy dan antigravity: provider, label/grup, plan, status, bar kuota (5 jam & mingguan untuk Gemini/agy, credits untuk FreePi), reset berikutnya, aksi (probe, pause, prioritas ↑↓, rotate, login ulang, pilih model, hapus dengan konfirmasi). Tombol **Tambah akun** dengan alur per provider (device code freecode, **Login with Google** Gemini dan Antigravity, **Sign in with GitHub** FreePi, API key atau impor CLI Command Code, login agy; impor file atau tempel cookie tetap ada sebagai cadangan) |
| **Models** | Katalog gabungan, filter per provider/kemampuan, tombol test per model (latency + jawaban), editor combo chain |
| **Logs** | Per request: waktu, klien/key, model, provider, akun, status, TTFT, durasi, token in/out/cached/reasoning, kode error; filter dan detail; live tail |
| **Usage** | Heatmap token per hari, tren token, TTFT dan kecepatan per model, rasio sukses |
| **Settings** | API key klien (buat/rotasi/cabut), admin key, port/bind, retensi log, reserve agy, impor state lama, peer (URL, kunci ter-masking), Telegram, R2, umur backup, versi |

Pilihan host dan peer: sidebar dan Settings menyimpan daftar peer (`id`, `name`, `url`, `admin_key`, `cf_client_id`/`cf_client_secret`) di tabel `peers`; kunci disegel dan API hanya mengembalikan 4 karakter terakhir. Dashboard tidak fetch lintas-origin: `ob-server` mem-proxy `/api/admin/peers/{id}/*` dan SSE `/api/admin/peers/{id}/stream`, mengirim admin key + header Cloudflare Access service token bila ada. Timeout 2 dtk koneksi / 5 dtk request, circuit breaker 30 dtk setelah 3 gagal; `POST`/`DELETE` tidak di-retry. Guard SSRF peer menolak link-local `169.254.0.0/16` dan URL non-HTTPS selain loopback (peer boleh di jaringan privat/loopback; aturan `image_url` lebih ketat, §8). Peer unreachable menampilkan waktu sehat terakhir + Retry, tanpa mengganggu host lokal.

Perilaku standar (`app-completeness`): sidebar dengan tombol buka/tutup dan drawer di HP, state loading/kosong/error di tiap halaman, konfirmasi sebelum hapus akun, pencarian/sort/paginasi di grid akun dan tabel log, tabel Logs tervirtualisasi (TanStack Virtual), keyboard dan fokus dialog benar, judul halaman per route.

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

- Satu folder `~/.onebridge/` (override `ONEBRIDGE_HOME`): `onebridge.db`, `config.env`, `media/`, `backups/`, `.lock`. Folder 0700, file 0600. Satu daemon per folder.
- Kredensial (cookie Google, token freecode/FreePi/Antigravity, API key Command Code, token agy, `peers.admin_key`, `cf_client_*`, bot token Telegram, secret R2 bila diisi dari dashboard) disegel AES-256-GCM per baris dengan AAD masing-masing (`account.id`, `peer.id`, `setting:telegram_bot_token`). Kunci master 32 byte di macOS Keychain (service `onebridge`) atau file 0600 yang ditunjuk `ONEBRIDGE_MASTER_KEY_FILE` (systemd `LoadCredential` di bbserver). Kunci tidak pernah ada di DB.
- Refresh token profil agy tetap di keyring OS service `agy-profiler` dan metadata di `~/.agy-profiler/profiles.json`, seperti agyp (bukan di DB), supaya agyp lama dan `onebridge agy` memakai entri yang sama selama migrasi. Slot yang dibaca CLI `agy` sendiri adalah `gemini:antigravity`. DB hanya menyimpan baris `accounts` tanpa secret (untuk dashboard) dan cache `quota_buckets`. Akun provider `antigravity` disegel di DB; `linked_to_agy` menautkannya ke profil agy lewat fingerprint.
- Scope API key (satu key boleh punya beberapa): `pool`, `group:<g>`, `account:<id>`, `mcp` (tool MCP baca), `mcp:admin` (tool MCP ubah). Admin bukan scope API key: hanya `ONEBRIDGE_ADMIN_KEY` atau cookie sesinya, jadi key `mcp:admin` tidak bisa memanggil `/api/admin`. Peer mengirim `Authorization: Bearer <admin key>` + `CF-Access-Client-Id`/`CF-Access-Client-Secret`.
- API key klien disimpan sebagai hash SHA-256, dibandingkan constant-time (`subtle`), ditampilkan penuh sekali saat dibuat.
- Bind default `127.0.0.1`. Bind non-loopback tanpa API key ditolak saat start.
- **Akses publik** (diubah ADR 0008, 2026-12-10: dengan `ONEBRIDGE_PUBLIC_API`, `/v1` dan `/p/*` menjawab lewat tunnel dengan API key; `/mcp` tetap loopback): tidak ada hostname API publik. `/v1`, `/p/*`, `/mcp` hanya loopback di bbserver; 9router di host yang sama memanggil `127.0.0.1:20140`. Satu-satunya hostname publik adalah dashboard `onebridge.badry.engineer` lewat Cloudflare Tunnel yang sudah ada, Cloudflare Access (policy `Allow` email owner saja) + admin key OneBridge → cookie `HttpOnly; SameSite=Strict`. Peer Mac → bbserver `/api/admin` memakai Cloudflare Access service token + admin key; keduanya disegel seperti kredensial lain. Bila `ONEBRIDGE_CF_ACCESS_AUD` disetel, `ob-server` memvalidasi `Cf-Access-Jwt-Assertion` terhadap JWK tim Access. Status implementasi (2026-12-07): atas pilihan owner, dashboard publik di bbserver tidak memakai Cloudflare Access, hanya admin key; `ONEBRIDGE_CF_ACCESS_*` tidak disetel. Akibatnya `Cf-Connecting-IP` tidak dipercaya, sehingga semua percobaan gagal lewat tunnel berbagi satu ember rate limit (alamat socket `127.0.0.1`): tebakan key salah dari luar bisa mengunci login dashboard publik sampai 60 dtk, sedangkan loopback langsung tetap bebas.
- Admin: loopback bebas **hanya** bila request tidak membawa header Cloudflare (`Cf-Connecting-IP`, `Cf-Access-Jwt-Assertion`, `Cf-Ray`) atau `X-Forwarded-For` dan `Host` adalah loopback; `cloudflared` tersambung dari `127.0.0.1`, jadi alamat socket saja tidak cukup. Selain itu wajib admin key → cookie sesi `HttpOnly; SameSite=Strict`; rate limit 5 gagal/60 dtk per IP klien asli (`Cf-Connecting-IP` hanya dipercaya bila `cf_access` diset; tanpa itu alamat socket). Yang dihitung gagal hanya kredensial yang dikirim dan salah: bearer/admin key salah atau `Cf-Access-Jwt-Assertion` tidak valid. Request tanpa kredensial dan cookie sesi yang tidak dikenal/kedaluwarsa dijawab 401 tanpa dihitung; loopback langsung tidak pernah kena rate limit; tolak `Sec-Fetch-Site: cross-site`.
- Token, cookie, dan key tidak pernah muncul di log, response admin (hanya 4 karakter terakhir), atau dashboard. Lapisan HTTP meredaksi header `Authorization`, `Cookie`, `DPoP` di log.
- `onebridge key export` adalah satu-satunya cara backup manual kunci master: file 0600, tidak pernah diunggah polos ke R2.
- Request log menyimpan metadata saja, bukan isi prompt. Retensi default 14 hari.
- **Login browser** (§5.6.3): cookie dan token yang ditangkap Mac untuk bbserver hanya ada di memori Mac dan dikirim lewat TLS (Access + admin key), tidak pernah ditulis ke disk Mac; ditolak bbserver → langsung dibuang. Koneksi CDP hanya ke `ws://127.0.0.1:<port>/devtools/...`. Folder Chrome sementara 0700 dihapus setelah proses Chrome selesai. `poll_secret` FreePi dan verifier OAuth tidak pernah dikirim ke frontend.
- **SSRF**: fetch `image_url` remote (semua provider multimodal) dan redirect media lewat filter saat dial yang menolak loopback, RFC1918/ULA, dan link-local IPv4/IPv6; lebih ketat dari guard peer (§7), karena URL-nya datang dari klien.
- **Fail-closed**: setiap flag keamanan boolean yang kosong atau tidak dikenal berarti mode aman (freepi-bridge lama menganggap flag kosong sebagai `true` dan mengizinkan bind non-loopback tanpa key).
- Rate limiter admin per IP punya batas ukuran map (eviction), supaya serangan banyak IP tidak memakan RAM bbserver.

## 9. Migrasi

1. `onebridge import` membaca state lama lalu menulis ke DB:
   - gsb: `~/.gemini-stealth-bridge/accounts/*.json`, `web-credentials.json` (akun `default`), dan opsional cookie DB Chrome bila dulu dipakai `--import-chrome`;
   - freecode: `~/.freecode-bridge/credentials.json` + `installation.json` (override `FREECODE_BRIDGE_HOME`);
   - FreePi: `~/.free-pi/agent/credentials.json` (field `token`, `issuer`), `FREEPI_TOKEN`, atau config unit lama (override `FREEPI_BRIDGE_DIR` / `FREEPI_CREDENTIALS`); setiap config lama (`config.env`, `config2.env`) menjadi akun terpisah, dedupe per `user_id`;
   - Command Code: `~/.commandcode/auth.json` (key dibaca dari `apiKey`, `api_key`, `COMMANDCODE_API_KEY`, atau `COMMAND_CODE_API_KEY`); auth file CPA `commandcode-bridge-*.json` hanya bila ada (CPA tidak terpasang di Mac; direktori auth CPA bisa di-override);
   - agy: `~/.agy-profiler/profiles.json` + katalog + keyring OS service `agy-profiler` (fallback `~/.agy-profiler/secrets/`).

   File lama tidak diubah atau dihapus. Import bisa diulang: akun yang sama (provider + nama) diperbarui, tidak digandakan.
2. bbserver: jalankan `onebridge.service` di `:20140` (dicek bebas di bbserver 2026-12-06) berdampingan dengan service lama. Arahkan node 9router satu per satu ke `/p/<provider>/v1` (id model tersimpan tidak berubah; 9router memotong prefiks node sebelum upstream), tes `/api/models/test`, lalu matikan service lama (`freepi-bridge`, `freepi-bridge-2`, `gemini-stealth-bridge`, `ofm`). Service lama dan foldernya disimpan 14 hari untuk rollback (rollback = arahkan node 9router kembali ke port lama dan start service lama), setelah itu dihapus bersih. Saat `ofm` dimatikan, 24 model EAC `sealIds` hilang; klien yang memakainya harus pindah provider.
3. Mac: satu `onebridge` via LaunchAgent menggantikan freepi-bridge lokal, freecode-bridge, dan perintah `agyp` (symlink `agyp` → `onebridge`). agyp TypeScript tetap terpasang sampai tes kesetaraan §5.14 lulus.
4. Command Code: setelah provider `commandcode` lulus tes kesetaraan (fixture NDJSON dan perbandingan dengan provider bawaan omp), tidak ada plugin CPA yang dicabut karena CPA tidak terpasang. Provider bawaan omp dan node 9router `cmc` diarahkan ke OneBridge.
5. freecode: instance Mac tetap menjadi jalur keluar freecode (egress SOCKS, §13 keputusan 1).

## 10. Tahapan

| Fase | Isi | Crate | Selesai bila | Perkiraan |
|---|---|---|---|---|
| M0 | Skeleton: workspace, config, store + migrasi, segel kredensial, auth, bus event, server, trait Provider + testkit, benchmark dasar, dashboard shell. Tiga spike live: (a) login Gemini di Chrome Mac dengan DBSC mati, cookie dipakai dari bbserver lalu rotasi setelah > 35 mnt; (b) satu akun Antigravity cadangan di Mac: `streamGenerateContent` langsung vs `agy -p` cold; (c) FreePi `connect/start` + `poll` dari IP bbserver | `onebridge`, `ob-core`, `ob-store`, `ob-server`, `web/` | `/health` jalan, `make check` hijau, dashboard terbuka di desktop dan HP, benchmark overhead < 5 ms p95; hasil tiga spike tercatat di `docs/behavior/` (gagal → desain alur itu ditinjau sebelum fasenya) | 4–5 hari |
| M1 | Router + katalog dinamis + provider `freecode`, `freepi` (multi-akun + Sign in with GitHub), `commandcode`, `openai-compat` + jalur `/p/*`; catatan perilaku ketiganya | `ob-router`, `providers/freecode`, `providers/freepi`, `providers/commandcode`, `providers/openai-compat` | Tes kesetaraan dengan bridge lama lulus; kasus FreePi (ads, reset session, capacity, antre 429) dan fixture NDJSON Command Code lulus; kontrak lulus; model yang belum ada di katalog bisa dipanggil (passthrough); instance `openai-compat` yang didaftarkan lewat API admin langsung melayani tanpa restart; dua akun FreePi melayani dua request paralel dan cooldown satu akun tidak menyentuh akun lain; akun FreePi bisa ditambah dari dashboard remote | 7–10 hari |
| M2 | Provider `gemini` + Login with Google (Mac → peer bbserver) + Responses + media + MCP inti | `providers/gemini`, `ob-server` (`/mcp`) | Tes kesetaraan dengan gsb lulus; chat, responses, gambar jalan dengan akun asli; tool MCP `web_search`, `status`, `quota`, `models`, `test_model`, `generate_image`/`generate_video` lulus tes kontrak MCP dan terpakai dari Claude Code; akun Gemini yang ditambah lewat Login with Google di Mac melayani dari bbserver dan cookie-nya tetap berputar setelah 1 jam | 8–12 hari |
| M3 | `freelane` + combo chain + jobs + halaman Logs & Usage + notifikasi Telegram (termasuk ringkasan model baru/hilang) + custom system prompt + tool MCP `logs`, `usage`, `account_action`, `catalog_sync`, `combo_upsert` + scope `mcp`/`mcp:admin` | `providers/freelane`, `onebridge` (jobs), `web/features/logs,usage` | Model free lane muncul dan menjawab; combo pindah model saat upstream 429; notifikasi terkirim dengan dedupe 1/jam | 4–5 hari |
| M4 | Modul agy + provider `antigravity` (jalur langsung + Login with Google) + tool MCP `agy_status`, `agy_use` | `ob-agy`, `providers/antigravity` | Ke-100 test case agyp lulus dalam Rust; `onebridge agy use best` memilih akun yang sama dengan `agyp use best` pada data yang sama; `antigravity/<model>` menjawab lewat egress Mac dengan semua tes pengaman lulus; akun `linked_to_agy` tidak dipakai selama `agy` berjalan | 7–10 hari |
| M5 | Import + migrasi bbserver + Mac + skrip deploy/rollback otomatis + backup R2 | `onebridge` (`import`), `deploy/` | Semua node 9router lewat OneBridge 7 hari tanpa regresi; deploy/rollback diuji di bbserver dan Mac; service lama dihapus | 3–4 hari + 7 hari observasi |
| M6 | Routing cerdas: `auto/*`, benchmark terjadwal, ramalan kuota + drain halus, tool MCP `bench_run` | `ob-router`, `onebridge` (jobs), `web/features/models` | `auto/coding` memilih model dengan tools yang sehat dan pindah saat model teratas 429; benchmark malam tidak melewati anggaran per provider; akun dengan ETA ≤ 15 mnt tidak dipilih lagi sebelum limit keras di tes router | 5–7 hari |

Perkiraan dihitung untuk owner + agent paruh waktu: total sekitar 7–9 minggu sampai service lama dimatikan (M0–M5), ditambah ±1 minggu untuk M6. Angka 7–9 minggu sudah termasuk tambahan 2026-12-07 (login lewat dashboard, FreePi multi-akun, provider `antigravity`, perbaikan hasil scan). Halaman dashboard dibangun bersama fasenya: Providers, Accounts, Models, Settings (API keys) di M1; peers dan login Mac → bbserver di M2; Logs dan Usage di M3. M2 (gemini) paling berisiko molor karena perilaku gsb paling banyak. Fase berikutnya mulai hanya bila kriteria "Selesai bila" fase sebelumnya terbukti.

**Perkiraan.** Sanity check ukuran: angka LOC memakai baris produksi — gsb ~28k (58.160 termasuk tes), freecode ~4,2k, freepi ~3,6k, agyp ~3,6k + 1,4k tes. Inti M2 tetap 7–10 hari (ditambah 1–2 hari untuk Login with Google) karena yang mahal bukan jumlah baris, tapi quirk stream, cookie, dan kuota gsb.

## 11. Risiko

- **ToS dan akun**: Gemini Web via cookie, auto-report iklan FreePi ("klaim iklan yang tidak dilihat", bisa memicu review akun), rotasi akun agy (Google menyebut rotasi multi-akun bisa terlihat seperti pooling), Command Code tidak resmi (ToS Command Code berlaku). OneBridge tidak menambah risiko baru, tapi menyatukan semuanya di satu tempat. Auto-ad dan auto-switch agy tetap bisa dimatikan per provider.
- **Antigravity jalur langsung**: Terms tambahan Antigravity §6(a)/(b) (dikutip di README agyp) melarang memakai token OAuth Antigravity langsung di software pihak ketiga dan memakai Antigravity sebagai proxy model; menjalankan CLI resmi lewat ACP atau headless tidak termasuk larangan itu. Pelanggaran berujung `403 TOS_VIOLATION`: akses Antigravity/Gemini CLI akun itu dimatikan (Gmail dan layanan Google lain tidak), dan banding dilaporkan hanya bisa sekali. Owner memilih jalur ini demi kecepatan (2026-12-07). Mitigasi: hanya akun cadangan, bukan akun Google utama; semua pengaman §5.6.1; `quarantined` permanen tanpa retry; provider bisa dimatikan kapan saja dan `ob-agy` (CLI resmi) tetap jalan.
- **FreePi multi-akun**: Terms FreePi melarang memakai banyak akun untuk menghindari batas dan sistem otomatis yang memakai layanan berlebihan; CLI-nya punya kode `account_review`, `ip_blocked`, `account_ceiling`. Banyak akun dari satu IP bbserver dengan ping iklan serempak mudah dikorelasikan. Mitigasi: `proxy_url` per akun, iklan hanya untuk akun yang baru dipakai dengan jitter, `account_review` → `quarantined` + Telegram.
- **Login Gemini di Mac, dipakai dari bbserver**: lompatan IP residensial → datacenter bisa memicu cek risiko Google (`1016`, redirect login, 403). Mitigasi: bbserver memverifikasi dari egress-nya sendiri sebelum menyimpan, `proxy_url` per akun, dan spike M0 membuktikan rotasi tetap jalan.
- **Upstream berubah tanpa pemberitahuan** (nama model Gemini, versi klien FreePi, `consent_version` login FreePi, versi CLI Command Code di header, versi dan `cl` klien Antigravity, endpoint OFM). Mitigasi: tiap provider crate sendiri; satu provider rusak tidak menjatuhkan yang lain, dan dashboard menandainya. Nilai yang sering berubah (versi klien) ada di config, bukan di kode.
- **Ukuran pekerjaan**: semua bridge ditulis baru di Rust; perilaku gsb (~28k baris Go produksi; 58.160 termasuk tes) paling besar dan paling banyak quirk. Mitigasi: catatan perilaku per provider sebelum menulis kode, rekaman trafik asli sebagai fixture, dan tes kesetaraan dengan bridge lama sebelum mematikannya.
- **Model EAC hilang**: 24 `sealIds` OFM, termasuk `moonshotai/kimi-k3.1-pro`, tidak dibawa. Setelah `ofm` dimatikan, model itu tidak tersedia lagi; ini konsekuensi sadar dari §3.
- **Build lebih berat**: compile Rust lebih lama dan BoringSSL butuh `cmake` + compiler C/C++. Mitigasi: cache CI, build release di runner asli per target.
- **Lisensi**: freepi-bridge GPL-3.0. Karena ditulis ulang dari perilaku dan hanya dipakai pribadi, aman. gsb, OFM, dan CommandCode-Bridge MIT. Jika binary OneBridge nanti dibagikan, port freepi perlu dicek ulang.

## 12. Metrik keberhasilan

- Jumlah proses bridge di bbserver: 4 → 1. Di Mac: freepi, freecode, agyp → 1. Tidak ada jalur Command Code terpisah: omp dan 9router lewat provider `commandcode` OneBridge.
- Semua cek harian (status, kuota, error) dari satu halaman dalam < 10 detik.
- Overhead OneBridge terhadap TTFT upstream < 5 ms p95 (diukur di log dan di benchmark CI).
- Token/s yang diterima klien = token/s upstream (selisih < 1%).
- RAM idle `onebridge` di bbserver < 30 MB.
- Tidak ada perubahan config di omp untuk model yang sudah dipakai; prefix `gsb/`, `fpi/`, `fp/`, `ofm/`, `cmc/` tetap diterima.
- Bridge OpenAI-compatible baru = isi form Add provider di dashboard, tanpa build ulang. Protokol baru = satu crate di `crates/providers/` + satu baris di registry, tanpa mengubah router atau API.
- Model baru dari upstream bisa dipanggil tanpa perubahan kode atau config, dan muncul di katalog paling lambat pada sync berikutnya.

## 13. Keputusan (owner, 2026-12-06 dan 2026-12-07)

1. **freecode di bbserver** (dihapus v0.1.23, 2026-12-10: owner memilih menghapus FreeCode seluruhnya karena upstream menolak inference dari IP bbserver; lihat `docs/behavior/freecode.md`): OneBridge bbserver memakai egress proxy per provider (`ONEBRIDGE_EGRESS_FREECODE`, SOCKS lewat Mac), supaya dashboard tetap satu. Mac tetap menjadi jalur keluar freecode.
2. **agy**: modul `ob-agy` hanya di Mac dulu. Koneksi 9router `agcpy`/`ag` di bbserver sudah dihapus (§5.7), jadi tidak ada yang perlu dipindah. Model Antigravity di `/v1` lewat provider `antigravity` (keputusan 15).
3. **Fitur OFM lain** (token saver, Headroom, account channel): tidak dibawa.
4. **Port**: `20140`, berdampingan dengan service lama selama migrasi.
5. **Command Code**: provider `commandcode` jalan di bbserver.
6. **Repo**: `BadryansahBangsawan/onebridge` (sejak 2026-12-08; sebelumnya org `badrylabs`), private, tanpa lisensi publik (lihat §11 Lisensi).
7. **Target deploy**: bbserver (Debian 12, x86_64, 2 vCPU / 4 GB RAM, swap sudah terpakai, jadi RAM idle kecil penting) sebagai instance utama, ditambah Mac (LaunchAgent) untuk agy dan egress freecode.
8. **Akses publik** (diubah ADR 0008, 2026-12-10, lihat §8): tidak ada hostname API publik. `/v1/*`, `/p/*`, `/mcp` loopback-only di bbserver; 9router memanggil `127.0.0.1:20140`. Hanya dashboard `onebridge.badry.engineer` yang publik lewat Cloudflare Tunnel + Access (email owner) + admin key. Peer Mac → bbserver `/api/admin` memakai service token Access + admin key, keduanya disegel.
9. **`/readyz`**: proses siap melayani (DB terbuka, router terbangun, HTTP up); tidak bergantung pada kesehatan provider/akun, supaya akun yang cooldown tidak memicu rollback deploy.
10. **Telegram**: notifikasi masuk milestone M3.
11. **Model dan provider terus bertambah**: tidak ada daftar model di kode; katalog dinamis, alias sebagai data, dan provider `openai-compat` yang didaftarkan dari dashboard (§5.6.2).
12. **MCP**: server MCP penuh di `/mcp` (§6.2) dengan tool baca/ubah terpisah lewat scope key; aksi berisiko tetap hanya di dashboard.
13. **Fitur tambahan**: model `auto/*`, notifikasi model baru, benchmark terjadwal, ramalan kuota (§5.16, M3 dan M6), dan custom system prompt per model/combo/auto/provider (§5.16, M3).
14. **Tambah akun dipermudah (2026-12-07)**: Gemini dan Antigravity lewat Login with Google, FreePi lewat Sign in with GitHub, semuanya dari dashboard (§5.6.3). Command Code tetap memakai alur bawaannya (API key/impor CLI); freecode tetap device code.
15. **Antigravity jalur langsung (2026-12-07)**: provider `antigravity` memakai cara 9router-go (API Cloud Code langsung, tanpa spawn `agy`) dengan aturan aman agyp dan pengaman tambahan (§5.6.1); hanya akun cadangan; egress residensial lewat Mac wajib, proxy mati = request ditolak. Risiko ToS diterima owner (§11). Diubah 2026-12-10 (pilihan owner): di bbserver Antigravity keluar langsung dari IP bbserver dengan `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT=true`; tanpa flag itu `direct` di luar Mac tetap ditolak (`docs/behavior/antigravity.md`). Diubah lagi 2026-12-10 (permintaan owner, v0.1.26): Antigravity jalan tanpa setup seperti FreePi. Ia masuk daftar provider default, egress bawaan `direct` di semua host (flag `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT` kini default `true`, `false` melarangnya), dan binary rilis membawa client secret OAuth dari secret CI. Risiko ban dari IP datacenter diterima owner; breaker lane tetap menjeda lane saat ada sinyal ban.
16. **FreePi multi-akun (2026-12-07)**: banyak akun FreePi per instance dengan state per akun, pemilihan akun idle dulu, dan cooldown sesuai cakupan error (§5.6.1).
17. **Perbaikan hasil scan bridge lama (2026-12-07)**: commit point reasoning, admission atomik, timeout per fase, clamp `Retry-After`, SSRF `image_url`, fail-closed, dan perbaikan per provider di §5.6.1, §5.8–§5.10, §6, §8 menjadi requirement.
18. **Latensi dan FreePi fill-first (2026-12-07)**: latensi serendah mungkin jadi tujuan jalur request (§5.9.1); reasoning diteruskan tanpa ditahan; FreePi memakai satu akun sampai habis, dengan pinjam akun idle saat akun utama sibuk (§5.9).
