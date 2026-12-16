<p align="center">
  <a href="https://getartcraft.com/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/brand/artcraft-logo-white.svg">
      <img alt="ArtCraft" src="docs/brand/artcraft-logo.svg" width="200">
    </picture>
  </a>
</p>

<p align="center">
  <img src="assets/app-icon/hicolor/256x256/apps/ai.storyteller.craft-anything.png" width="128" height="128" alt="Ikon Craft Anything: burung gagak terukir di atas ubin biru">
</p>

<h1 align="center">Craft Anything</h1>

<p align="center">
  <a href="README.md">English</a> · <a href="README.ja.md">日本語</a> · <a href="README.zh.md">简体中文</a> · <a href="README.zh-hant.md">繁體中文</a> · <a href="README.ko.md">한국어</a> · <a href="README.es.md">Español</a> · <a href="README.fr.md">Français</a> · <a href="README.it.md">Italiano</a> · <a href="README.vi.md">Tiếng Việt</a> · <a href="README.pt.md">Português</a> · <a href="README.th.md">ไทย</a> · <a href="README.tr.md">Türkçe</a> · <b>Bahasa Indonesia</b>
</p>

<p align="center">
  <b>Lihat cara kerja situs web, aplikasi, atau game apa pun, lalu minta AI membuatkan versi milikmu sendiri; mesin open-source clean-room dalam Rust murni.</b><br>
  Arahkan ke target, beri tahu apa yang kamu inginkan, dan alat ini akan mempelajari aslinya dengan perangkat inspeksi nyata,<br>
  meminta agen coding membangun proyek baru, membandingkan hasilnya dengan versi asli, lalu menyempurnakannya.
</p>

<p align="center">
  <img alt="100% Rust" src="https://img.shields.io/badge/100%25-Rust-b7410e?style=flat-square&logo=rust">
  <img alt="macOS · Windows · Linux · FreeBSD · Web" src="https://img.shields.io/badge/macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20FreeBSD%20%C2%B7%20Web-native-2d81ff?style=flat-square">
  <img alt="Lisensi: MIT ATAU Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-3a3a3a?style=flat-square">
  <img alt="Status: alfa awal" src="https://img.shields.io/badge/status-early%20alpha-d69e2e?style=flat-square">
  <br>
  <a href="https://sonarcloud.io/project/overview?id=storytold_craft-anything"><img alt="Dipindai oleh SonarCloud" src="https://img.shields.io/badge/Scanned_by-SonarCloud-4b9fd5?style=flat-square&logo=sonarqubecloud&logoColor=white"></a>
  <a href="https://coderabbit.ai"><img alt="Ditinjau oleh CodeRabbit" src="https://img.shields.io/coderabbit/prs/github/storytold/craft-anything?style=flat-square&label=Reviewed%20by%20CodeRabbit&logo=coderabbit"></a>
</p>

<p align="center">
  <a href="https://discord.gg/artcraft"><img alt="Bergabung dengan komunitas ArtCraft di Discord" src="https://img.shields.io/badge/Join%20us%20on%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" height="40"></a>
</p>

<p align="center">
  <a href="#unduhan"><b>Unduh Craft Anything</b></a> ·
  <a href="https://getartcraft.com/">ArtCraft</a> ·
  <a href="https://getartcraft.com/apps">Semua Aplikasi Crafting</a>
</p>

<br>

<p align="center">
  <img src="docs/images/project-website.png" alt="Proyek situs web di Craft Anything: bagian pemeriksaan mencantumkan apa yang belum cocok dan seberapa mirip tiap halaman, pembuat menyatakan versinya sudah siap, kartu persetujuan meminta izin sebelum menjalankan perintah, dan rencana menunjukkan dua dari empat langkah selesai" width="100%">
  <br>
  <sub>Proyek situs web: tiap pemeriksaan menunjukkan seberapa mirip hasil buatannya, kamu menyetujui hal-hal di luar aturan, dan rencana menampilkan apa yang masih tersisa.</sub>
</p>

> [!NOTE]
> **ArtCraft adalah komunitas seniman dari berbagai latar belakang.** Pelukis, fotografer,
> pembuat film, ilustrator, desainer, animator, penghobi, hingga orang yang baru mulai memegang pensil
> minggu lalu. Jika kamu berkarya, kamu bagian dari kami. **[Ayo menyapa di Discord](https://discord.gg/artcraft).**

<p align="center">
  <a href="#cara-kerja">Cara kerja</a> ·
  <a href="#dua-cara-penggunaan">Dua cara penggunaan</a> ·
  <a href="#ai">AI</a> ·
  <a href="#dibuat-untuk-agen">Agen</a> ·
  <a href="#di-balik-layar">Di balik layar</a> ·
  <a href="#mulai">Mulai</a> ·
  <a href="#status">Status</a> ·
  <a href="#unduhan">Unduhan</a> ·
  <a href="https://discord.gg/artcraft">Discord</a>
</p>

<br>

<table>
  <tr>
    <td width="25%" valign="top">
      <h3>🔍 Pelajari apa saja</h3>
      Situs web, aplikasi desktop, aplikasi ponsel, game, dan file: alat inspeksi nyata mencari tahu cara pembuatannya dan apa yang dilakukannya, lengkap dengan bukti di balik setiap jawaban.
    </td>
    <td width="25%" valign="top">
      <h3>🛠️ Buat versimu sendiri</h3>
      Beri tahu apa yang kamu inginkan ("Buat ulang situs web ini", "Buat ulang gameplay game ini dalam Rust") dan agen coding akan membangun proyek baru sesuai stack yang kamu minta.
    </td>
    <td width="25%" valign="top">
      <h3>✅ Diperiksa, bukan ditebak</h3>
      Setiap hasil buatan dibandingkan dengan aslinya (halaman di tiga ukuran layar, uji mandiri dari game itu sendiri, atau jalannya aplikasi) lalu disempurnakan hingga mendekati aslinya.
    </td>
    <td width="25%" valign="top">
      <h3>🤖 Siap untuk agen</h3>
      320 alat yang masing-masing tersedia sebagai perintah CLI dan alat MCP, sehingga agen mana pun dapat menjalankan mesin yang sama dengan aplikasinya. Tidak perlu AI untuk melakukan inspeksi.
    </td>
  </tr>
</table>

<br>

## Cara kerja

Arahkan Craft Anything ke target, beri tahu apa yang kamu inginkan, lalu tekan Start. Prosesnya berjalan dalam empat langkah,
dan bertanya dengan bahasa yang sederhana saat keputusan ada di tanganmu:

1. **Study:** memeriksa aslinya: halaman-halamannya di setiap lebar layar, kodenya, file-filenya, dan cara kerjanya.
2. **Build:** agen coding membangun proyek baru menggunakan bahasa, framework, atau engine yang
   disebutkan dalam permintaanmu (atau pilihan default yang sesuai).
3. **Check:** membandingkan hasil buatan dengan aslinya dan mencatat apa saja yang belum cocok.
4. **Ready:** buka, mainkan, atau pratinjau hasilnya, atau minta perubahan agar disempurnakan kembali.

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/images/make.png" alt="Layar Make: pilih situs web, aplikasi, atau game untuk dibuat ulang, ketik alamatnya, pilih Clean room atau Deep, tulis keinginanmu, lalu tekan Start" width="100%"><br>
      <sub><b>Make:</b> pilih yang ingin dibuat ulang, tulis maumu, lalu tekan Start.</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/images/project-game.png" alt="Proyek game ular yang telah selesai dengan seluruh langkah tuntas dan tombol Play the game" width="100%"><br>
      <sub><b>Ready:</b> mainkan gamenya, atau minta perubahan di kolom bawah.</sub>
    </td>
  </tr>
</table>

## Dua cara penggunaan

- **Simple** (default): "Apa yang ingin kamu buat?" Pilih situs web, aplikasi, atau game, jelaskan maumu,
  lalu tekan Start. Halaman proyek menampilkan keempat langkah (Study → Build → Check → Ready), apa yang
  sedang dikerjakan agen dalam bahasa sederhana, kartu pertanyaan dan persetujuan, tingkat kemiripan hasil, serta
  tombol untuk membuka hasil atau foldernya. Minta perubahan melalui kolom di bagian bawah.
  "Just look inside" membuka target untuk tanya jawab tanpa membangun apa pun (dalam mode Deep).
- **Advanced**: meja kerja lengkap: seluruh alat (Ctrl/Cmd+K), fungsi, string, pseudo-C,
  disassembly, hex, call graph, bukti, bagian yang belum diketahui, job, log, dan konsol agen.

Kedua mode menjalankan mesin yang sama.

## Clean room atau Deep

- **Clean room** (default): tidak ada bagian dalam target asli yang dibaca, baik kode, file, maupun kode sumber
  halamannya. Craft Anything bekerja hanya dari apa yang terlihat: gambar yang kamu tambahkan, situs web sebagaimana
  dilihat pengunjung (tangkapan layar, teks yang tampak, tata letak terukur, warna, font dan jarak, serta menu yang dibuka),
  dan jika kamu mengizinkan, tangkapan layar jendela aplikasi. Alat yang mencoba melihat ke bagian dalam akan ditolak
  dan memberi tahu cara mengaktifkan mode Deep.
- **Deep**: seluruh alat digunakan, khusus untuk penggunaan pribadimu. Kode dan file program dibaca memakai
  mesin bawaan (serta Ghidra jika terpasang), JavaScript situs web dibaca dan halaman awalnya
  dipantau, dan pembuat boleh memanfaatkan semuanya.

Clean room adalah aturan mengenai apa yang diizinkan dan ditolak oleh Craft Anything. Fitur ini bukan sandbox
sistem operasi dan tidak mengisolasi komputermu. Agen coding yang kamu jalankan tetap bertindak atas namamu, dan apa yang bisa
dibaca, ditulis, atau dijalankannya bergantung pada izinnya sendiri. Alat milik agen mana saja yang dapat dibatasi oleh
Craft Anything berbeda-beda pada tiap agen; untuk alat Claude Code di dalam obrolan dan pertanyaan, lihat
[`docs/claude-code.md`](docs/claude-code.md).

Beralihlah lewat bilah judul atau Settings, dengan `settings_set deep_mode true`, atau untuk satu kali perintah CLI dengan
`--deep` (atau `--clean-room`).

<p align="center">
  <img src="docs/images/workbench.png" alt="Meja kerja Advanced: daftar fungsi, pseudo-C dari fungsi yang dipilih, agen yang menjawab pertanyaan lewat pemanggilan alat, dan catatan bukti" width="100%">
  <br>
  <sub><b>Advanced:</b> fungsi, pseudo-C, agen, dan bukti di balik setiap jawaban.</sub>
</p>

## AI

Proses membangun proyek membutuhkan agen coding di komputermu. **Claude Code** didukung terlebih dahulu: Craft
Anything menjalankan program `claude` milikmu sendiri yang tidak dimodifikasi, menggunakan akun loginmu sendiri; Craft Anything
tidak pernah melihat atau mengelola akunmu. Penggunaannya tunduk pada perjanjianmu sendiri dengan
Anthropic. Lihat [docs/claude-code.md](docs/claude-code.md) untuk cara dan alasannya. Adaptor Codex
sudah tersedia tetapi belum diuji pada instalasi nyata. **GitHub Copilot** dapat memakai Copilot CLI
yang terpasang lewat ACP: login secara terpisah dengan `copilot login`. **Grok Build** dapat memakai
program `grok` yang terpasang lewat ACP (`grok agent stdio`): login secara terpisah dengan `grok login`.
Lihat [docs/grok.md](docs/grok.md). **Kimi Code CLI** dapat memakai program `kimi` yang terpasang lewat
ACP (`kimi acp`): login secara terpisah dengan `kimi login`; fitur ini belum dijalankan secara langsung. Agen lain yang mendukung ACP (Gemini CLI,
Qwen Code, opencode, goose, Hermes, Maki, Devin) dapat dipilih pada tiap backend; dari daftar tersebut, Maki
dan Devin sudah dijalankan secara langsung (Devin mengautentikasi memakai kunci yang tersimpan di backend — login CLI-nya sendiri
tidak berlaku lewat ACP). Anthropic, OpenAI, OpenRouter, xAI (Grok, jika `XAI_API_KEY`
diatur), dan server lokal yang kompatibel dengan OpenAI tersedia untuk tanya jawab dan analisis (Settings → AI).

## Dibuat untuk agen

Setiap alat juga merupakan subperintah CLI dan alat MCP, sehingga agen dapat mempelajari target atau menjalankan
seluruh proses pembuatan ulang tanpa perlu membuka aplikasi:

```sh
craft-anything-cli commands                                   # semua alat, dikelompokkan berdasarkan toolset
craft-anything-cli mcp                                        # sediakan semuanya untuk klien MCP mana pun
craft-anything-cli rebuild https://example.com "Recreate this website"
```

Hasilnya berupa catatan bukti lengkap dengan tingkat kepercayaan, cakupan, dan batasannya; hasil yang besar dikembalikan
sebagai ringkasan terlebih dahulu dan dapat ditelusuri per halaman dengan `core_evidence_browse`. `craft-anything-cli setup`
menghubungkan Craft Anything ke aplikasi agen coding.

## Di balik layar

Mesin reverse-engineering dalam Rust murni dengan 320 alat (300 di dalam mesin, sisanya di lapisan AI dan
pengaturan) untuk program native, .NET, Java, Android, Apple, Electron/JavaScript, situs web,
firmware, tangkapan paket jaringan, basis data, dan file game. Decoder, disassembler, dan
decompiler bawaannya bekerja tanpa program eksternal; mode Deep memanfaatkan semuanya, serta Ghidra jika
terpasang. Mesin ini menggerakkan aplikasi desktop (egui), CLI, dan server MCP, serta sebagian komponennya berjalan di
peramban sebagai WebAssembly. Daftar lengkapnya tersedia di [docs/tools.md](docs/tools.md).

## Mulai

Membutuhkan Rust **1.97 atau lebih baru** (salah satu dependensi memerlukannya; jalankan `rustup update`). Di Debian atau Ubuntu,
aplikasi desktop juga memerlukan:

```sh
sudo apt-get install build-essential libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libxrandr-dev libxi-dev libgl1-mesa-dev libgtk-3-dev
```

Lalu jalankan:

```sh
git clone https://github.com/storytold/craft-anything && cd craft-anything
cargo run --release -p craft-anything                # aplikasi desktop
cargo install --path apps/craft-anything-cli         # CLI, sebagai `craft-anything-cli`
craft-anything-cli doctor                            # memeriksa instalasi, agen coding, dan mesin
```

Proses membangun membutuhkan agen coding yang sudah login di komputermu (lihat [AI](#ai)); `doctor` akan memberi tahu apa yang
masih kurang. Bangun ulang dari baris perintah (pertanyaan akan diajukan di terminal):

```sh
craft-anything-cli rebuild https://example.com "Recreate this website"
craft-anything-cli rebuild - "A snake game in Rust" --rounds 1
craft-anything-cli rebuild https://example.com "Make the header blue" --continue-in "<folder proyek>"
craft-anything-cli rebuild - "Add a contact form" --project-folder "<foldermu>" --existing edit
```

Proyek baru disimpan di `Documents/Craft Anything` (ubah di Settings → General). Setiap folder
proyek berisi `craft.json` (permintaan, target, status, dan riwayat), `capture/` (data yang
direkam dari target), `app/` (proyek yang dihasilkan), `checks/` (tiap perbandingan dengan
aslinya), `investigation.cany/` (bukti), dan `inbox/` (pertanyaan terbuka).

Proyek juga bisa dimulai di folder pilihanmu (Choose a folder… di bawah tombol Start, atau `--project-folder`).
Jika folder tersebut sudah berisi file, kamu menentukan perannya: sebagai aplikasi itu sendiri, yang akan diedit langsung di tempat oleh pembuat,
atau sebagai bahan awal, dengan aplikasi dibangun di dalam `app/` di sebelahnya (Settings → General dapat
mengingat jawaban ini). Settings → General juga menampilkan proyek dari folder lain; menghapusnya
hanya mengeluarkannya dari daftar.

## Status

> [!IMPORTANT]
> **Status:** Craft Anything berada dalam tahap alfa awal. Berikut apa yang sudah berjalan hari ini, apa yang masih sebagian, dan rencana berikutnya:
>
> - **Berjalan hari ini:** aplikasi desktop (Simple dan Advanced), CLI, dan server MCP; alur kerja
>   Study → Build → Check → Ready untuk situs web, aplikasi, dan game dengan Claude Code sebagai
>   pembuat; pemeriksaan situs web pada tiga lebar layar; pembuatan ulang game di Unity, Unreal, atau Godot; mode Deep
>   dengan Ghidra; gambar dan model 3D buatan AI (opsional, menggunakan kunci fal.ai milikmu sendiri); plugin (server MCP,
>   serta komponen WASM pada build dengan opsi `wasm-plugins`).
> - **Sebagian tersedia:** membangun dengan kunci API dan agen coding lain (sudah dibangun, belum diuji secara langsung),
>   pemeriksaan perilaku untuk aplikasi dan game, serta beberapa alat mesin yang baru diuji pada target tiruan.
> - **Dirilis:** rilis publik dengan installer untuk Windows, macOS, Linux, dan FreeBSD sudah
>   tersedia di [halaman Releases](https://github.com/storytold/craft-anything/releases); statusnya
>   masih alfa.
>
> [docs/STATUS.md](docs/STATUS.md) berisi rincian dan cara tiap bagian diuji,
> [docs/tool-status.md](docs/tool-status.md) memuat daftar periksa per alat, dan
> [docs/ROADMAP.md](docs/ROADMAP.md) berisi rencana per item. Silakan laporkan issue, atau beri tahu kami jika ada yang
> bermasalah di [Discord](https://discord.gg/artcraft).

**Penggunaan yang bertanggung jawab.** Gunakan Craft Anything pada perangkat lunak yang kamu miliki atau berhak kamu periksa. Alat ini tidak pernah
melewati DRM, login, atau anti-cheat. Pembuatan ulang merekonstruksi tata letak, gaya, dan perilaku berdasarkan bukti;
agen diinstruksikan untuk tidak menyalin logo, foto, atau teks kecuali kamu memastikan bahwa kamu memilikinya atau telah mendapat
izin.

**Memasang dependensi akan menjalankan kode.** Ketika pembuat memasang dependensi proyek, perintah dijalankan
di komputermu, dan paket-paket dapat menjalankan kode saat proses instalasi. npm menjalankan skrip instalasi tiap paket
secara default, dan skrip build Rust maupun paket sumber Python menjalankan kode penyiapannya masing-masing.
Craft Anything akan meminta izin sebelum menjalankan jenis perintah yang belum pernah digunakan di proyek ini (`npm`, `cargo`…).
Memilih "always allow" untuk `npm` mengizinkan semua perintah npm berikutnya berjalan tanpa konfirmasi lagi, jadi pilih opsi itu hanya
untuk proyek yang dependensinya kamu percayai. Untuk memasang paket npm tanpa skrip instalasinya,
jalankan `npm install --ignore-scripts`.

## Unduhan

Di GitHub, [rilis terbaru](https://github.com/storytold/craft-anything/releases/latest) memuat seluruh build di bawah ini, dan [semua rilis](https://github.com/storytold/craft-anything/releases) menyimpan versi-versi sebelumnya beserta catatannya. `<ver>` pada nama file adalah nomor versi, dan `SHA256SUMS.txt` mencantumkan checksum untuk setiap file.

### Windows

| Build | Installer | Portabel |
|---|---|---|
| x64 (Intel/AMD 64-bit) | `craft-anything-<ver>-windows-x64.msi` | `craft-anything-<ver>-windows-x64-portable.zip` |
| arm64 (Snapdragon dan PC ARM lainnya) | `craft-anything-<ver>-windows-arm64.msi` | `craft-anything-<ver>-windows-arm64-portable.zip` |

Penginstal dan file eksekusi sudah ditandatangani secara digital (code-signed). Versi zip portabel menyimpan pengaturannya di sebelah aplikasi.

### macOS

| Build | File | Catatan |
|---|---|---|
| Aplikasi, universal (Apple silicon + Intel) | `craft-anything-<ver>-macos-universal.dmg` | Ditandatangani dan dinotarisasi |
| Alat baris perintah, universal | `craft-anything-cli-<ver>-macos-universal.zip` | Ditandatangani dan dinotarisasi; butuh pemeriksaan daring, jadi utamakan salinan di dalam aplikasi (di bawah) |

Versi setelah 0.2.0 menyertakan alat baris perintah di dalam aplikasi, sehingga kamu tidak memerlukan zip
terpisah. Untuk memakai baris perintah, buat tautan ke salinan di dalam aplikasi. Salinan ini tercakup oleh
notarisasi aplikasi itu sendiri, sehingga macOS membukanya tanpa pemeriksaan daring:

```sh
mkdir -p ~/.local/bin
ln -sf "/Applications/Craft Anything.app/Contents/MacOS/craft-anything-cli" ~/.local/bin/craft-anything-cli
~/.local/bin/craft-anything-cli --version
```

Perintah ini mengasumsikan aplikasi berada di `/Applications`; jika milikmu ada di tempat lain, masukkan jalur tersebut ke
dalam perintah (tulis folder home sebagai `$HOME`, seperti `"$HOME/Applications/Craft Anything.app/…"`:
`~` tidak diekspansi di dalam tanda kutip). `ln -sf` menimpa `craft-anything-cli` yang sudah ada di `~/.local/bin`, seperti yang berasal dari
zip. Tautan akan berhenti berfungsi jika kamu memindahkan atau mengganti nama aplikasi; jalankan ulang perintah dengan lokasi
yang baru.

Kamu hanya memerlukan zip terpisah jika ingin menggunakan baris perintah tanpa aplikasinya. Unduhan zip melalui peramban
bisa terhenti dengan pesan "Apple could not verify craft-anything-cli" (program tunggal tidak dapat membawa tiket
notarisasinya sendiri, sehingga macOS harus memeriksanya secara daring). Unduhan lewat terminal tidak
diperiksa dengan cara ini, jadi gunakan perintah berikut sebagai gantinya:

```sh
ver=0.2.0   # ganti dengan versi yang kamu inginkan
curl -fLO "https://github.com/storytold/craft-anything/releases/download/v$ver/craft-anything-cli-$ver-macos-universal.zip"
ditto -x -k "craft-anything-cli-$ver-macos-universal.zip" .
mkdir -p ~/.local/bin
mv "craft-anything-cli-$ver-macos-universal/craft-anything-cli" ~/.local/bin/
~/.local/bin/craft-anything-cli --version
```

Agar bisa dijalankan cukup dengan mengetik `craft-anything-cli`, tambahkan `~/.local/bin` ke `PATH` milikmu.

Jika salinan yang diblokir sudah terlanjur ada, klik Done (bukan Move to Bin), lalu jalankan
`xattr -d com.apple.quarantine <jalur ke craft-anything-cli>`, atau izinkan lewat System Settings →
Privacy & Security → Open Anyway.

#### Memeriksa apakah unduhan Mac telah ditandatangani dan dinotarisasi

Setiap rilis Mac ditandatangani dengan sertifikat Developer ID dan dinotarisasi oleh Apple. Untuk memeriksa unduhan
sendiri, jalankan perintah berikut di Terminal (ganti `<ver>` dengan versinya dan sesuaikan jalurnya):

```sh
# Disk image: "accepted" dan "source=Notarized Developer ID" berarti lolos
spctl --assess --type open --context context:primary-signature -v "craft-anything-<ver>-macos-universal.dmg"
# Tiket notarisasi terlampir: mencetak "The validate action worked!"
xcrun stapler validate "craft-anything-<ver>-macos-universal.dmg"

# Aplikasi, setelah membuka disk image: tanda tangan harus terverifikasi
codesign --verify --deep --strict --verbose=2 "/Volumes/<nama disk image>/Craft Anything.app"
spctl --assess --type execute --verbose "/Volumes/<nama disk image>/Craft Anything.app"

# Alat baris perintah: program tunggal tidak bisa membawa tiket, jadi macOS memeriksanya secara daring
codesign --verify --strict --verbose=2 ~/.local/bin/craft-anything-cli
codesign -dv --verbose=4 ~/.local/bin/craft-anything-cli 2>&1 | grep Authority
```

Baris `Authority` harus menampilkan sertifikat "Developer ID Application". Jika pemeriksaan gagal, jangan
jalankan file tersebut; laporkan beserta output dan tag rilisnya.

### Linux

| Format | x86_64 | aarch64 (ARM64) | Catatan |
|---|---|---|---|
| AppImage | `craft-anything-<ver>-linux-x86_64.AppImage` | `craft-anything-<ver>-linux-aarch64.AppImage` | Berjalan di mana saja; memperbarui dirinya sendiri dengan [AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate) (file `.zsync`) |
| Flatpak | `craft-anything-<ver>-linux-x86_64.flatpak` | `craft-anything-<ver>-linux-aarch64.flatpak` | Berjalan di sandbox, sehingga tidak bisa membuka peramban di komputermu yang diperlukan untuk mempelajari situs web, atau memakai compiler dan toolchain di komputermu (Rust, compiler C, Unity, atau Unreal) yang diperlukan untuk membangun: gunakan paket lain untuk keperluan tersebut; `flatpak install --user <file>` |
| Debian/Ubuntu | `craft-anything-<ver>-linux-x86_64.deb` | `craft-anything-<ver>-linux-aarch64.deb` | |
| Fedora/RHEL/openSUSE | `craft-anything-<ver>-linux-x86_64.rpm` | `craft-anything-<ver>-linux-aarch64.rpm` | |
| Tarball | `craft-anything-<ver>-linux-x86_64.tar.gz` | `craft-anything-<ver>-linux-aarch64.tar.gz` | Ekstrak di mana saja |

Build RISC-V (riscv64) tersedia dalam format `craft-anything-<ver>-linux-riscv64.tar.gz`, `craft-anything-<ver>-linux-riscv64.deb`, dan `craft-anything-<ver>-linux-riscv64.rpm`.

AppImage juga membawa CLI di dalamnya: jalankan `<AppImage> --cli <perintah>` (misalnya
`<AppImage> --cli mcp` untuk klien MCP), atau buat tautan ke AppImage bernama
`craft-anything-cli` lalu jalankan.

### FreeBSD

Versi FreeBSD minimum yang didukung saat ini adalah 15.1. Arsip prabangun saat ini
dibuat untuk FreeBSD 15.1-STABLE; versi FreeBSD yang lebih lama tidak didukung.

| Build | File |
|---|---|
| x86_64 | `craft-anything-<ver>-freebsd-x86_64.tar.gz` |
| aarch64 (ARM64) | `craft-anything-<ver>-freebsd-aarch64.tar.gz` |

### Web (WebAssembly)

| Build | File | Catatan |
|---|---|---|
| Penampil peramban | `craft-anything-web-<ver>.zip` | Mengenali jenis suatu file langsung di peramban (file tidak pernah meninggalkan peramban); hosting folder ini di server web statis mana pun ([packaging/web/README.md](packaging/web/README.md)) |

<br>

<p align="center">
  <a href="https://discord.gg/artcraft"><img alt="Bergabung dengan komunitas ArtCraft di Discord" src="https://img.shields.io/badge/Join%20us%20on%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" height="40"></a>
</p>

<h3 align="center">Ayo berkarya bersama kami</h3>

<p align="center">
  Discord kami adalah tempat berkumpulnya seniman dari berbagai bidang: orang-orang yang melukis, memotret, menggambar, mengedit film,
  menata huruf, hingga mereka yang masih mencari tahu apa yang suka mereka buat. Bagikan apa yang sedang kamu kerjakan,
  minta bantuan, beri tahu kami bagian yang rusak, atau sampaikan fitur yang kamu harapkan dari alat-alat ini.
  Apa pun mediummu dan berapa pun lama kamu menekuninya, kamu disambut hangat di sini.
</p>

<p align="center">
  <a href="https://discord.gg/artcraft"><b>discord.gg/artcraft</b></a> ·
  <a href="https://getartcraft.com/">getartcraft.com</a> ·
  <a href="https://getartcraft.com/apps">Aplikasi Crafting</a> ·
  <a href="https://github.com/storytold/craft-anything">Craft Anything</a>
</p>

---

## Rangkaian Aplikasi Craft

| | Aplikasi | Kegunaan | Kode | Pelajari lebih lanjut |
|:-:|---|---|---|---|
| <img src="https://raw.githubusercontent.com/storytold/photocraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.photocraft.png" alt="" width="32" height="32"> | **PhotoCraft** | Penyuntingan gambar: layer, mask, tipografi, dan file PSD asli | [GitHub](https://github.com/storytold/photocraft) | [Situs web](https://getartcraft.com/apps/photocraft) |
| <img src="https://raw.githubusercontent.com/storytold/vectorcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.vectorcraft.png" alt="" width="32" height="32"> | **VectorCraft** | Ilustrasi vektor | [GitHub](https://github.com/storytold/vectorcraft) | [Situs web](https://getartcraft.com/apps/vectorcraft) |
| <img src="https://raw.githubusercontent.com/storytold/filmcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.filmcraft.png" alt="" width="32" height="32"> | **FilmCraft** | Penyuntingan video, warna, dan suara | [GitHub](https://github.com/storytold/filmcraft) | [Situs web](https://getartcraft.com/apps/filmcraft) |
| <img src="https://raw.githubusercontent.com/storytold/lightcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.lightcraft.png" alt="" width="32" height="32"> | **LightCraft** | Pustaka foto dan pemrosesan RAW | [GitHub](https://github.com/storytold/lightcraft) | [Situs web](https://getartcraft.com/apps/lightcraft) |
| <img src="https://raw.githubusercontent.com/storytold/pdfcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.pdfcraft.png" alt="" width="32" height="32"> | **PdfCraft** | Membaca, mengatur, dan melindungi PDF | [GitHub](https://github.com/storytold/pdfcraft) | [Situs web](https://getartcraft.com/apps/pdfcraft) |
| <img src="https://raw.githubusercontent.com/storytold/effectcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.effectcraft.png" alt="" width="32" height="32"> | **EffectCraft** | Grafis gerak dan efek visual | [GitHub](https://github.com/storytold/effectcraft) | [Situs web](https://getartcraft.com/apps/effectcraft) |
| <img src="https://raw.githubusercontent.com/storytold/designcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.designcraft.png" alt="" width="32" height="32"> | **DesignCraft** | Tata letak halaman dan penerbitan | [GitHub](https://github.com/storytold/designcraft) | [Situs web](https://getartcraft.com/apps/designcraft) |
| <img src="https://raw.githubusercontent.com/storytold/figcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.figcraft.png" alt="" width="32" height="32"> | **FigCraft** | Desain antarmuka dan pembuatan prototipe | [GitHub](https://github.com/storytold/figcraft) | [Situs web](https://getartcraft.com/apps/figcraft) |
| <img src="https://raw.githubusercontent.com/storytold/wordcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.wordcraft.png" alt="" width="32" height="32"> | **WordCraft** | Pengolah kata dan dokumen | [GitHub](https://github.com/storytold/wordcraft) | [Situs web](https://getartcraft.com/apps/wordcraft) |
| <img src="https://raw.githubusercontent.com/storytold/soundcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.soundcraft.png" alt="" width="32" height="32"> | **SoundCraft** | Perekaman dan penyuntingan audio | [GitHub](https://github.com/storytold/soundcraft) | [Situs web](https://getartcraft.com/apps/soundcraft) |
| <img src="https://raw.githubusercontent.com/storytold/deckcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.deckcraft.png" alt="" width="32" height="32"> | **DeckCraft** | Presentasi dan slide | [GitHub](https://github.com/storytold/deckcraft) | [Situs web](https://getartcraft.com/apps/deckcraft) |
| <img src="https://raw.githubusercontent.com/storytold/cadcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.cadcraft.png" alt="" width="32" height="32"> | **CADCraft** | Desain berbantuan komputer (CAD) | [GitHub](https://github.com/storytold/cadcraft) | [Situs web](https://getartcraft.com/apps/cadcraft) |
| <img src="https://raw.githubusercontent.com/storytold/gridcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.gridcraft.png" alt="" width="32" height="32"> | **GridCraft** | Spreadsheet dan data | [GitHub](https://github.com/storytold/gridcraft) | [Situs web](https://getartcraft.com/apps/gridcraft) |
| <img src="https://raw.githubusercontent.com/storytold/texturecraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.texturecraft.png" alt="" width="32" height="32"> | **TextureCraft** | Lukis tekstur 3D | [GitHub](https://github.com/storytold/texturecraft) | [Situs web](https://getartcraft.com/apps/texturecraft) |
| <img src="https://raw.githubusercontent.com/storytold/materialcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.materialcraft.png" alt="" width="32" height="32"> | **MaterialCraft** | Material prosedural berbasis node | [GitHub](https://github.com/storytold/materialcraft) | [Situs web](https://getartcraft.com/apps/materialcraft) |
| <img src="https://raw.githubusercontent.com/storytold/craft-anything/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.craft-anything.png" alt="" width="32" height="32"> | **Craft Anything** | Lihat cara kerja perangkat lunak apa pun, lalu buat versimu sendiri | [GitHub](https://github.com/storytold/craft-anything) | [Situs web](https://getartcraft.com/apps/craft-anything) |
| <img src="https://raw.githubusercontent.com/tangency-labs/solidcraft/main/assets/icons/app/linux/exports/hicolor/64x64/apps/io.tangencylabs.solidcraft.png" alt="" width="32" height="32"> | **SolidCraft** | CAD 3D parametrik oleh Tangency Labs (aplikasi komunitas) | [GitHub](https://github.com/tangency-labs/solidcraft) | |
| <img src="https://raw.githubusercontent.com/storytold/anicraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.anicraft.png" alt="" width="32" height="32"> | **AniCraft** | Animasi vektor 2D | [GitHub: AniCraft](https://github.com/storytold/anicraft) | [Situs web](https://getartcraft.com/apps/anicraft) |
|  | **ArtCraft** | Pembuatan gambar dan video berbantuan AI | [GitHub: ArtCraft](https://github.com/storytold/artcraft) | [Situs web](https://getartcraft.com/) |
| <img src="https://raw.githubusercontent.com/storytold/craft-launcher/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.artcraft-launcher.png" alt="" width="32" height="32"> | **ArtCraft Launcher** | Temukan dan pasang aplikasi Craft | [GitHub: ArtCraft Launcher](https://github.com/storytold/craft-launcher) | [Rilis](https://github.com/storytold/craft-launcher/releases) |
| <img src="https://raw.githubusercontent.com/storytold/fontcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.fontcraft.png" alt="" width="32" height="32"> | **FontCraft** | Jelajahi, bandingkan, dan kelola font | [GitHub: FontCraft](https://github.com/storytold/fontcraft) |  |
| <img src="https://raw.githubusercontent.com/storytold/loopcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.loopcraft.png" alt="" width="32" height="32"> | **LoopCraft** | Ketukan, pola musik, dan lagu | [GitHub: LoopCraft](https://github.com/storytold/loopcraft) |  |
| <img src="https://raw.githubusercontent.com/storytold/stencilcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.stencilcraft.png" alt="" width="32" height="32"> | **StencilCraft** | Desain stensil dan persiapan pemotongan | [GitHub: StencilCraft](https://github.com/storytold/stencilcraft) |  |


## Lisensi dan kredit

Craft Anything dilisensikan secara ganda di bawah [MIT](LICENSE-MIT) atau [Apache-2.0](LICENSE-APACHE), sesuai pilihanmu.
Hak cipta (c) 2026 ArtCraft Team dan para kontributor Craft Anything ([CONTRIBUTORS.md](CONTRIBUTORS.md)). Pemberitahuan wajib tercantum dalam [NOTICE](NOTICE).

Font, ikon, gambar, dan aset bawaan lainnya tetap mempertahankan lisensi terbukanya masing-masing; setiap aset dicantumkan
beserta pembuat, sumber, dan lisensinya di dalam [ATTRIBUTION.md](ATTRIBUTION.md).

Tangkapan layar menampilkan contoh proyek yang dibuat untuk dokumentasi ini: example.com, game ular, dan program
kalkulator sederhana.

Nama ArtCraft, wordmark, dan logo di dalam [`docs/brand/`](docs/brand/) adalah merek dagang dari
ArtCraft Team dan tidak tercakup dalam lisensi ini. Aset tersebut hanya boleh digunakan tanpa modifikasi, dan hanya sebagai
bagian dari repositori ini serta Craft Anything, sesuai ketentuan [`docs/brand/LICENSE-brand.txt`](docs/brand/LICENSE-brand.txt).
Fork dan versi modifikasi wajib menghapusnya.

<p align="center">
  <a href="https://getartcraft.com/"><img alt="ArtCraft" src="docs/brand/artcraft-mark.svg" width="28"></a><br>
  <sub>Dibuat oleh tim dan komunitas <a href="https://getartcraft.com/">ArtCraft</a>.</sub>
</p>
