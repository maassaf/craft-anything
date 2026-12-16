<p align="center">
  <a href="https://getartcraft.com/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/brand/artcraft-logo-white.svg">
      <img alt="ArtCraft" src="docs/brand/artcraft-logo.svg" width="200">
    </picture>
  </a>
</p>

<p align="center">
  <img src="assets/app-icon/hicolor/256x256/apps/ai.storyteller.craft-anything.png" width="128" height="128" alt="Craft Anything ഐക്കൺ: നീല ടൈലിൽ കൊത്തിയെടുത്ത ഒരു കാക്ക">
</p>

<h1 align="center">Craft Anything</h1>

<p align="center">
  <a href="README.md">English</a> · <a href="README.hi">हिन्दी</a> · <b>മലയാളം</b> · <a href="README.gj">ગુજરાતી</a> · <a href="README.ja.md">日本語</a> · <a href="README.zh.md">简体中文</a> · <a href="README.zh-hant.md">繁體中文</a> · <a href="README.ko.md">한국어</a> · <a href="README.es.md">Español</a> · <a href="README.fr.md">Français</a> · <a href="README.it.md">Italiano</a> · <a href="README.vi.md">Tiếng Việt</a> · <a href="README.pt.md">Português</a> · <a href="README.th.md">ไทย</a> · <a href="README.tr.md">Türkçe</a>
</p>

<p align="center">
  <b>ഏതൊരു വെബ്‌സൈറ്റും, ആപ്പും അല്ലെങ്കിൽ ഗെയിമും എങ്ങനെ പ്രവർത്തിക്കുന്നുവെന്ന് കാണുക, തുടർന്ന് AI ഉപയോഗിച്ച് നിങ്ങളുടെ സ്വന്തം പതിപ്പ് നിർമ്മിക്കുക; പൂർണ്ണമായും Rust-ൽ നിർമ്മിച്ച ഒരു ഓപ്പൺ സോഴ്‌സ്, ക്ലീൻ-റൂം എഞ്ചിൻ.</b><br>
  ഇതിനെ ഒരു ലക്ഷ്യത്തിലേക്ക് ചൂണ്ടിക്കാണിക്കുക, നിങ്ങൾക്ക് എന്താണ് വേണ്ടതെന്ന് പറയുക, യഥാർത്ഥ പരിശോധനാ ടൂളുകൾ ഉപയോഗിച്ച് ഇത് ഒറിജിനലിനെ പഠിക്കുന്നു,<br>
  ഒരു കോഡിംഗ് ഏജന്റിനെക്കൊണ്ട് പുതിയൊരു പ്രോജക്റ്റ് നിർമ്മിപ്പിക്കുന്നു, ഫലം ഒറിജിനലുമായി താരതമ്യം ചെയ്ത് മെച്ചപ്പെടുത്തുന്നു.
</p>

<p align="center">
  <img alt="100% Rust" src="https://img.shields.io/badge/100%25-Rust-b7410e?style=flat-square&logo=rust">
  <img alt="macOS · Windows · Linux · FreeBSD · Web" src="https://img.shields.io/badge/macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20FreeBSD%20%C2%B7%20Web-native-2d81ff?style=flat-square">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-3a3a3a?style=flat-square">
  <img alt="Status: early alpha" src="https://img.shields.io/badge/status-early%20alpha-d69e2e?style=flat-square">
  <br>
  <a href="https://sonarcloud.io/project/overview?id=storytold_craft-anything"><img alt="Scanned by SonarCloud" src="https://img.shields.io/badge/Scanned_by-SonarCloud-4b9fd5?style=flat-square&logo=sonarqubecloud&logoColor=white"></a>
  <a href="https://coderabbit.ai"><img alt="Reviewed by CodeRabbit" src="https://img.shields.io/coderabbit/prs/github/storytold/craft-anything?style=flat-square&label=Reviewed%20by%20CodeRabbit&logo=coderabbit"></a>
</p>

<p align="center">
  <a href="https://discord.gg/artcraft"><img alt="Discord-ലെ ArtCraft കമ്മ്യൂണിറ്റിയിൽ ചേരുക" src="https://img.shields.io/badge/Join%20us%20on%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" height="40"></a>
</p>

<p align="center">
  <a href="#ഡൗൺലോഡുകൾ"><b>Craft Anything ഡൗൺലോഡ് ചെയ്യുക</b></a> ·
  <a href="https://getartcraft.com/">ArtCraft</a> ·
  <a href="https://getartcraft.com/apps">എല്ലാ ക്രാഫ്റ്റിംഗ് ആപ്പുകളും</a>
</p>

<br>

<p align="center">
  <img src="docs/images/project-website.png" alt="Craft Anything-ലെ ഒരു വെബ്‌സൈറ്റ് പ്രോജക്റ്റ്: ഇതുവരെ പൊരുത്തപ്പെടാത്ത കാര്യങ്ങളും ഓരോ പേജും എത്രത്തോളം സമാനമാണെന്നും പരിശോധന കാണിക്കുന്നു, ബിൽഡർ അതിന്റെ പതിപ്പ് തയ്യാറാണെന്ന് പറയുന്നു, ഒരു കമാൻഡ് പ്രവർത്തിപ്പിക്കുന്നതിന് മുമ്പ് ഒരു അംഗീകാര കാർഡ് ചോദിക്കുന്നു, കൂടാതെ നാലിൽ രണ്ട് ഘട്ടങ്ങൾ പൂർത്തിയായതായി പ്ലാൻ കാണിക്കുന്നു" width="100%">
  <br>
  <sub>ഒരു വെബ്‌സൈറ്റ് പ്രോജക്റ്റ്: ബിൽഡ് എത്രത്തോളം സമാനമാണെന്ന് ഓരോ പരിശോധനയും പറയുന്നു, നിയമങ്ങൾക്ക് പുറത്തുള്ള എന്തിനും നിങ്ങൾ അംഗീകാരം നൽകുന്നു, ബാക്കിയുള്ളവ എന്താണെന്ന് പ്ലാൻ കാണിക്കുന്നു.</sub>
</p>

> [!NOTE]
> **ജീവിതത്തിന്റെ എല്ലാ തുറകളിലുമുള്ള കലാകാരന്മാരുടെ ഒരു കൂട്ടായ്മയാണ് ArtCraft.** ചിത്രകാരന്മാർ, ഫോട്ടോഗ്രാഫർമാർ,
> ചലച്ചിത്ര പ്രവർത്തകർ, ഇല്ലസ്ട്രേറ്റർമാർ, ഡിസൈനർമാർ, ആനിമേറ്റർമാർ, ഹോബിയായി ചെയ്യുന്നവർ, കഴിഞ്ഞ ആഴ്ച മാത്രം പെൻസിൽ കയ്യിലെടുത്തവർ.
> നിങ്ങൾ എന്തെങ്കിലും നിർമ്മിക്കുന്ന ആളാണെങ്കിൽ, നിങ്ങൾ ഞങ്ങളിൽ ഒരാളാണ്. **[Discord-ൽ വന്ന് ഹായ് പറയൂ](https://discord.gg/artcraft).**

<p align="center">
  <a href="#ഇത്-എങ്ങനെ-പ്രവർത്തിക്കുന്നു">ഇത് എങ്ങനെ പ്രവർത്തിക്കുന്നു</a> ·
  <a href="#ഇത്-ഉപയോഗിക്കാനുള്ള-രണ്ട്-വഴികൾ">ഉപയോഗിക്കാനുള്ള രണ്ട് വഴികൾ</a> ·
  <a href="#ai">AI</a> ·
  <a href="#ഏജന്റുകൾക്കായി-നിർമ്മിച്ചത്">ഏജന്റുകൾ</a> ·
  <a href="#സാങ്കേതിക-വിശദാംശങ്ങൾ">സാങ്കേതിക വിശദാംശങ്ങൾ</a> ·
  <a href="#ആരംഭിക്കുക">ആരംഭിക്കുക</a> ·
  <a href="#നിലവിലെ-അവസ്ഥ">നിലവിലെ അവസ്ഥ</a> ·
  <a href="#ഡൗൺലോഡുകൾ">ഡൗൺലോഡുകൾ</a> ·
  <a href="https://discord.gg/artcraft">Discord</a>
</p>

<br>

<table>
  <tr>
    <td width="25%" valign="top">
      <h3>🔍 എന്തും പഠിക്കുക</h3>
      വെബ്‌സൈറ്റുകൾ, ഡെസ്‌ക്‌ടോപ്പ് ആപ്പുകൾ, ഫോൺ ആപ്പുകൾ, ഗെയിമുകൾ, ഫയലുകൾ: അവ എങ്ങനെ നിർമ്മിച്ചുവെന്നും എന്ത് ചെയ്യുന്നുവെന്നും യഥാർത്ഥ പരിശോധനാ ടൂളുകൾ കണ്ടെത്തുന്നു, ഓരോ ഉത്തരത്തിനും പിന്നിലുള്ള തെളിവുകൾ സഹിതം.
    </td>
    <td width="25%" valign="top">
      <h3>🛠️ നിങ്ങളുടേത് നിർമ്മിക്കുക</h3>
      നിങ്ങൾക്ക് എന്താണ് വേണ്ടതെന്ന് പറയുക ("ഈ വെബ്‌സൈറ്റ് പുനഃസൃഷ്ടിക്കുക", "ഈ ഗെയിമിന്റെ ഗെയിംപ്ലേ Rust-ൽ പുനഃസൃഷ്ടിക്കുക"), നിങ്ങൾ ആവശ്യപ്പെടുന്ന സ്റ്റാക്കിൽ ഒരു കോഡിംഗ് ഏജന്റ് പുതിയ പ്രോജക്റ്റ് നിർമ്മിക്കുന്നു.
    </td>
    <td width="25%" valign="top">
      <h3>✅ പരിശോധിച്ചത്, ഊഹിച്ചതല്ല</h3>
      ഓരോ ബിൽഡും ഒറിജിനലുമായി താരതമ്യം ചെയ്യുകയും (മൂന്ന് സ്ക്രീൻ വീതികളിലുള്ള പേജുകൾ, ഗെയിമിന്റെ സ്വന്തം സെൽഫ്-ടെസ്റ്റ്, ആപ്പിന്റെ പ്രവർത്തനങ്ങൾ) അടുത്തെത്തുന്നതുവരെ മെച്ചപ്പെടുത്തുകയും ചെയ്യുന്നു.
    </td>
    <td width="25%" valign="top">
      <h3>🤖 ഏജന്റ്-റെഡി</h3>
      320 ടൂളുകൾ, ഓരോന്നും ഒരു CLI കമാൻഡും ഒരു MCP ടൂളുമാണ്, അതിനാൽ ആപ്പ് ഉപയോഗിക്കുന്ന അതേ എഞ്ചിൻ ഏത് ഏജന്റിനും പ്രവർത്തിപ്പിക്കാൻ കഴിയും. പരിശോധനയ്ക്ക് AI ആവശ്യമില്ല.
    </td>
  </tr>
</table>

<br>

## ഇത് എങ്ങനെ പ്രവർത്തിക്കുന്നു

Craft Anything ഒരു ലക്ഷ്യത്തിലേക്ക് ചൂണ്ടിക്കാണിക്കുക, നിങ്ങൾക്ക് എന്താണ് വേണ്ടതെന്ന് പറയുക, Start അമർത്തുക. ഇത് നാല് ഘട്ടങ്ങളിലായാണ് പ്രവർത്തിക്കുന്നത്,
തീരുമാനം നിങ്ങളുടേതാകുമ്പോൾ ലളിതമായ വാക്കുകളിൽ നിങ്ങളോട് ചോദിക്കുന്നു:

1. **പഠനം (Study):** ഒറിജിനൽ പരിശോധിക്കുക: എല്ലാ വീതിയിലുമുള്ള അതിന്റെ പേജുകൾ, അതിന്റെ കോഡ്, അതിന്റെ ഫയലുകൾ, അത് എങ്ങനെ പ്രവർത്തിക്കുന്നു.
2. **നിർമ്മാണം (Build):** നിങ്ങളുടെ അഭ്യർത്ഥനയിൽ പറയുന്ന ഭാഷയിലോ, ഫ്രെയിംവർക്കിലോ അല്ലെങ്കിൽ എഞ്ചിനിലോ (അല്ലെങ്കിൽ അനുയോജ്യമായ ഒരു ഡിഫോൾട്ടിൽ) ഒരു കോഡിംഗ് ഏജന്റ് പുതിയൊരു പ്രോജക്റ്റ് നിർമ്മിക്കുന്നു.
3. **പരിശോധന (Check):** ബിൽഡിനെ ഒറിജിനലുമായി താരതമ്യം ചെയ്ത് ഇതുവരെ പൊരുത്തപ്പെടാത്ത കാര്യങ്ങൾ പട്ടികപ്പെടുത്തുക.
4. **തയ്യാർ (Ready):** ഫലം തുറക്കുക, കളിക്കുക അല്ലെങ്കിൽ പ്രിവ്യൂ ചെയ്യുക, അല്ലെങ്കിൽ മാറ്റങ്ങൾക്കായി ആവശ്യപ്പെടുക, അത് മെച്ചപ്പെടുത്തും.

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/images/make.png" alt="Make സ്ക്രീൻ: പുനഃസൃഷ്ടിക്കാൻ ഒരു വെബ്‌സൈറ്റ്, ആപ്പ് അല്ലെങ്കിൽ ഗെയിം തിരഞ്ഞെടുക്കുക, വിലാസം ടൈപ്പ് ചെയ്യുക, Clean room അല്ലെങ്കിൽ Deep തിരഞ്ഞെടുക്കുക, നിങ്ങൾക്ക് എന്താണ് വേണ്ടതെന്ന് പറഞ്ഞ് Start അമർത്തുക" width="100%"><br>
      <sub><b>Make:</b> എന്താണ് പുനഃസൃഷ്ടിക്കേണ്ടതെന്ന് തിരഞ്ഞെടുക്കുക, നിങ്ങൾക്ക് എന്താണ് വേണ്ടതെന്ന് പറയുക, Start അമർത്തുക.</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/images/project-game.png" alt="എല്ലാ ഘട്ടങ്ങളും പൂർത്തിയാക്കിയ ഒരു സ്നേക്ക് ഗെയിം പ്രോജക്റ്റും Play the game ബട്ടണും" width="100%"><br>
      <sub><b>Ready:</b> ഗെയിം കളിക്കുക, അല്ലെങ്കിൽ താഴെ മാറ്റങ്ങൾക്കായി ആവശ്യപ്പെടുക.</sub>
    </td>
  </tr>
</table>

## ഇത് ഉപയോഗിക്കാനുള്ള രണ്ട് വഴികൾ

- **ലളിതം (Simple - ഡിഫോൾട്ട്):** "നിങ്ങൾക്ക് എന്താണ് നിർമ്മിക്കേണ്ടത്?" ഒരു വെബ്‌സൈറ്റ്, ആപ്പ് അല്ലെങ്കിൽ ഗെയിം തിരഞ്ഞെടുക്കുക, അതിനെക്കുറിച്ച് വിവരിക്കുക,
  Start അമർത്തുക. ഒരു പ്രോജക്റ്റ് പേജ് നാല് ഘട്ടങ്ങൾ (Study → Build → Check → Ready), ലളിതമായ വാക്കുകളിൽ ഏജന്റ് എന്താണ് ചെയ്യുന്നത്,
  ചോദ്യ-അംഗീകാര കാർഡുകൾ, ഫലം എത്രത്തോളം സമാനമാണ്, ഫലമോ അതിന്റെ ഫോൾഡറോ തുറക്കാനുള്ള ബട്ടണുകൾ എന്നിവ കാണിക്കുന്നു. താഴെയുള്ള ബോക്സിൽ മാറ്റങ്ങൾക്കായി ആവശ്യപ്പെടുക.
  "Just look inside" (ഉള്ളിലേക്ക് മാത്രം നോക്കുക) ഒന്നും നിർമ്മിക്കാതെ തന്നെ ചോദ്യങ്ങൾക്കായി ഒരു ലക്ഷ്യം തുറക്കുന്നു (Deep മോഡിൽ).
- **അഡ്വാൻസ്ഡ് (Advanced):** പൂർണ്ണ വർക്ക്‌ബെഞ്ച്: എല്ലാ ടൂളും (Ctrl/Cmd+K), ഫംഗ്ഷനുകൾ, സ്ട്രിംഗുകൾ, സ്യൂഡോ-C (pseudo-C),
  ഡിസ്അസംബ്ലി, ഹെക്സ്, കോൾ ഗ്രാഫുകൾ, തെളിവുകൾ, അജ്ഞാതമായവ, ജോലികൾ, ലോഗുകൾ, ഏജന്റ് കൺസോൾ എന്നിവ.

രണ്ട് മോഡുകളും ഒരേ എഞ്ചിനെയാണ് പ്രവർത്തിപ്പിക്കുന്നത്.

## ക്ലീൻ റൂം (Clean room) അല്ലെങ്കിൽ ഡീപ്പ് (Deep)

- **ക്ലീൻ റൂം (ഡിഫോൾട്ട്):** ഒറിജിനലിന്റെ ഉള്ളിലുള്ള ഒന്നും വായിക്കില്ല, അതിന്റെ കോഡോ, ഫയലുകളോ, പേജ് സോഴ്‌സോ ഒന്നും തന്നെ.
  നിങ്ങൾക്ക് കാണാൻ കഴിയുന്നതിൽ നിന്നാണ് Craft Anything പ്രവർത്തിക്കുന്നത്: നിങ്ങൾ ചേർക്കുന്ന ചിത്രങ്ങൾ, ഒരു സന്ദർശകൻ കാണുന്നത് പോലെയുള്ള വെബ്‌സൈറ്റ്
  (സ്ക്രീൻഷോട്ടുകൾ, കാണാവുന്ന ടെക്സ്റ്റ്, അളന്ന ലേഔട്ട്, നിറങ്ങൾ, ഫോണ്ടുകൾ, സ്പേസിംഗ്, തുറന്ന മെനുകൾ)
  കൂടാതെ, നിങ്ങൾ അനുവദിക്കുമ്പോൾ, ആപ്പിന്റെ വിൻഡോയുടെ ഒരു ചിത്രം. ഉള്ളിലേക്ക് നോക്കുന്ന ടൂളുകൾ നിരസിക്കപ്പെടുകയും
  Deep മോഡ് എങ്ങനെ ഓണാക്കാമെന്ന് പറയുകയും ചെയ്യും.
- **ഡീപ്പ് (Deep):** നിങ്ങളുടെ സ്വകാര്യ ഉപയോഗത്തിനായി എല്ലാ ടൂളും ഉപയോഗിക്കുന്നു. ബിൽറ്റ്-ഇൻ എഞ്ചിനുകൾ (ഇൻസ്റ്റാൾ ചെയ്തിട്ടുണ്ടെങ്കിൽ Ghidra-യും) ഉപയോഗിച്ച്
  ഒരു പ്രോഗ്രാമിന്റെ കോഡും ഫയലുകളും വായിക്കുന്നു, വെബ്‌സൈറ്റിന്റെ JavaScript വായിക്കുകയും അതിന്റെ സ്റ്റാർട്ട് പേജ് നിരീക്ഷിക്കുകയും ചെയ്യുന്നു,
  ബിൽഡർക്ക് ഇവയെല്ലാം ഉപയോഗിക്കാം.

Craft Anything എന്ത് നൽകുന്നുവെന്നും എന്ത് നിരസിക്കുന്നുവെന്നും ഉള്ള ഒരു നിയമമാണ് ക്ലീൻ റൂം. ഇതൊരു ഓപ്പറേറ്റിംഗ്-സിസ്റ്റം സാൻഡ്‌ബോക്‌സ് അല്ല:
ഇത് നിങ്ങളുടെ കമ്പ്യൂട്ടറിനെ വേർതിരിക്കുന്നില്ല. നിങ്ങൾ പ്രവർത്തിപ്പിക്കുന്ന ഒരു കോഡിംഗ് ഏജന്റ് ഇപ്പോഴും നിങ്ങളായി തന്നെയാണ് പ്രവർത്തിക്കുന്നത്, അതിന് എന്ത് വായിക്കാനും
എഴുതാനും പ്രവർത്തിപ്പിക്കാനും കഴിയും എന്നത് അതിന്റെ സ്വന്തം അനുമതികളെ ആശ്രയിച്ചിരിക്കുന്നു. ഒരു ഏജന്റിന്റെ സ്വന്തം ടൂളുകളിൽ ഏതൊക്കെയാണ് Craft Anything-ന്
നിരസിക്കാൻ കഴിയുക എന്നത് ഏജന്റിനനുസരിച്ച് വ്യത്യാസപ്പെടുന്നു; ചാറ്റുകളിലും ചോദ്യങ്ങളിലും Claude Code-ന്റെ ടൂളുകൾക്കായി,
[`docs/claude-code.md`](docs/claude-code.md) കാണുക.

ടൈറ്റിൽ ബാറിലോ Settings-ലോ, `settings_set deep_mode true` ഉപയോഗിച്ചോ, അല്ലെങ്കിൽ ഒരു CLI റണ്ണിനായി
`--deep` (അല്ലെങ്കിൽ `--clean-room`) ഉപയോഗിച്ചോ മാറുക.

<p align="center">
  <img src="docs/images/workbench.png" alt="അഡ്വാൻസ്ഡ് വർക്ക്‌ബെഞ്ച്: ഒരു ഫംഗ്ഷൻ ലിസ്റ്റ്, തിരഞ്ഞെടുത്ത ഫംഗ്ഷന്റെ സ്യൂഡോ-C, ഒരു ടൂൾ കോൾ ഉപയോഗിച്ച് ചോദ്യത്തിന് ഉത്തരം നൽകുന്ന ഏജന്റ്, തെളിവുകളുടെ ലെഡ്ജർ" width="100%">
  <br>
  <sub><b>അഡ്വാൻസ്ഡ് (Advanced):</b> ഫംഗ്ഷനുകൾ, സ്യൂഡോ-C, ഏജന്റ്, ഓരോ ഉത്തരത്തിനും പിന്നിലുള്ള തെളിവുകൾ.</sub>
</p>

## AI

നിർമ്മാണത്തിന് നിങ്ങളുടെ കമ്പ്യൂട്ടറിൽ ഒരു കോഡിംഗ് ഏജന്റ് ആവശ്യമാണ്. **Claude Code** ആണ് ആദ്യം പിന്തുണയ്ക്കുന്നത്: Craft
Anything നിങ്ങളുടെ സ്വന്തം, മാറ്റം വരുത്താത്ത `claude` പ്രോഗ്രാം പ്രവർത്തിപ്പിക്കുന്നു, അത് നിങ്ങളുടെ സ്വന്തം സൈൻ-ഇൻ ഉപയോഗിക്കുന്നു; Craft Anything
ഒരിക്കലും നിങ്ങളുടെ അക്കൗണ്ട് കാണുകയോ കൈകാര്യം ചെയ്യുകയോ ചെയ്യുന്നില്ല. ഇതിന്റെ നിങ്ങളുടെ ഉപയോഗം Anthropic-മായുള്ള നിങ്ങളുടെ സ്വന്തം കരാറിന് കീഴിലാണ് വരുന്നത്.
എങ്ങനെയെന്നും എന്തുകൊണ്ടെന്നും അറിയാൻ [docs/claude-code.md](docs/claude-code.md) കാണുക. ഒരു Codex അഡാപ്റ്റർ നിലവിലുണ്ടെങ്കിലും യഥാർത്ഥ ഇൻസ്റ്റാളിൽ ഇതുവരെ പരിശോധിച്ചിട്ടില്ല.
**GitHub Copilot**-ന് ACP വഴി നിങ്ങളുടെ ഇൻസ്റ്റാൾ ചെയ്ത Copilot CLI ഉപയോഗിക്കാൻ കഴിയും: `copilot login` ഉപയോഗിച്ച് പ്രത്യേകം സൈൻ ഇൻ ചെയ്യുക.
**Grok Build**-ന് ACP (`grok agent stdio`) വഴി നിങ്ങളുടെ ഇൻസ്റ്റാൾ ചെയ്ത `grok` പ്രോഗ്രാം ഉപയോഗിക്കാൻ കഴിയും: `grok login` ഉപയോഗിച്ച് പ്രത്യേകം സൈൻ ഇൻ ചെയ്യുക.
[docs/grok.md](docs/grok.md) കാണുക. **Kimi Code CLI**-ന് ACP (`kimi acp`) വഴി നിങ്ങളുടെ ഇൻസ്റ്റാൾ ചെയ്ത `kimi` പ്രോഗ്രാം ഉപയോഗിക്കാൻ കഴിയും:
`kimi login` ഉപയോഗിച്ച് പ്രത്യേകം സൈൻ ഇൻ ചെയ്യുക; ഇത് ഇതുവരെ ലൈവായി പ്രവർത്തിപ്പിച്ചിട്ടില്ല. ACP സംസാരിക്കുന്ന മറ്റ് ഏജന്റുകളിലേക്ക് (Gemini CLI,
Qwen Code, opencode, goose, Hermes, Maki, Devin) ഓരോ ബാക്കെൻഡിനും അനുസരിച്ച് മാറാവുന്നതാണ്; അവയിൽ, Maki-യും
Devin-ഉം ലൈവായി പ്രവർത്തിപ്പിച്ചിട്ടുണ്ട് (Devin ബാക്കെൻഡിന്റെ സംഭരിച്ച കീ ഉപയോഗിച്ചാണ് പ്രാമാണീകരിക്കുന്നത് — ACP-യിൽ അതിന്റെ സ്വന്തം CLI സൈൻ-ഇൻ കണക്കാക്കില്ല).
ചോദ്യങ്ങൾക്കും വിശകലനത്തിനുമായി Anthropic, OpenAI, OpenRouter, xAI (Grok, `XAI_API_KEY` സജ്ജീകരിക്കുമ്പോൾ), ലോക്കൽ OpenAI-അനുയോജ്യമായ സെർവറുകൾ എന്നിവ ലഭ്യമാണ് (Settings → AI).

## ഏജന്റുകൾക്കായി നിർമ്മിച്ചത്

ഓരോ ടൂളും ഒരു CLI സബ്‌കമാൻഡും ഒരു MCP ടൂളുമാണ്, അതിനാൽ ആപ്പ് ഇല്ലാതെ തന്നെ ഒരു ഏജന്റിന് ലക്ഷ്യത്തെ പഠിക്കാനോ പൂർണ്ണ പുനർനിർമ്മാണം നടത്താനോ കഴിയും:

```sh
craft-anything-cli commands                                   # ഓരോ ടൂളും, ടൂൾസെറ്റ് പ്രകാരം
craft-anything-cli mcp                                        # ഏത് MCP ക്ലയന്റിനും അവ നൽകുക
craft-anything-cli rebuild https://example.com "Recreate this website"
```

ഫലങ്ങൾ അവയുടെ ആത്മവിശ്വാസം, കവറേജ്, പരിമിതികൾ എന്നിവയോടുകൂടിയ തെളിവ് രേഖകളാണ് (evidence records); വലിയവ ആദ്യം ഒരു സംഗ്രഹമായി തിരികെ വരികയും
`core_evidence_browse` ഉപയോഗിച്ച് പേജ് ചെയ്യുകയും ചെയ്യുന്നു. `craft-anything-cli setup` Craft Anything-നെ കോഡിംഗ്-ഏജന്റ് ആപ്പുകളുമായി ബന്ധിപ്പിക്കുന്നു.

## സാങ്കേതിക വിശദാംശങ്ങൾ (Under the hood)

നേറ്റീവ് പ്രോഗ്രാമുകൾ, .NET, Java, Android, Apple, Electron/JavaScript, വെബ്‌സൈറ്റുകൾ, ഫേംവെയർ, പാക്കറ്റ് ക്യാപ്‌ചറുകൾ, ഡാറ്റാബേസുകൾ, ഗെയിം ഫയലുകൾ എന്നിവയ്ക്കായി
320 ടൂളുകൾ (എഞ്ചിനിൽ 300 എണ്ണം, ബാക്കിയുള്ളവ AI, സെറ്റപ്പ് ലെയറുകളിൽ നിന്ന്) ഉള്ള ഒരു പ്യുവർ-Rust റിവേഴ്സ്-എഞ്ചിനീയറിംഗ് എഞ്ചിൻ. ഇതിന്റെ സ്വന്തം ഡീകോഡറുകൾ,
ഡിസ്അസംബ്ലർ, ഡീകംപൈലർ എന്നിവ പുറത്തുനിന്നുള്ള ഒരു പ്രോഗ്രാമും ഇല്ലാതെ പ്രവർത്തിക്കുന്നു; Deep മോഡ് അവയെല്ലാം ഉപയോഗിക്കുന്നു, ഇൻസ്റ്റാൾ ചെയ്തിട്ടുണ്ടെങ്കിൽ Ghidra-യും.
ഇത് ഡെസ്‌ക്‌ടോപ്പ് ആപ്പ് (egui), CLI, MCP സെർവർ എന്നിവയ്ക്ക് കരുത്ത് പകരുന്നു, കൂടാതെ ഇതിന്റെ ചില ഭാഗങ്ങൾ ബ്രൗസറിൽ WebAssembly ആയി പ്രവർത്തിക്കുന്നു. പൂർണ്ണ ലിസ്റ്റ് [docs/tools.md](docs/tools.md)-ൽ ഉണ്ട്.

## ആരംഭിക്കുക

Rust **1.97 അല്ലെങ്കിൽ പുതിയത്** ആവശ്യമാണ് (ഒരു ഡിപൻഡൻസിക്ക് ഇത് ആവശ്യമാണ്; `rustup update`). Debian അല്ലെങ്കിൽ Ubuntu-വിൽ,
ഡെസ്‌ക്‌ടോപ്പ് ആപ്പിന് ഇവയും ആവശ്യമാണ്:

```sh
sudo apt-get install build-essential libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libxrandr-dev libxi-dev libgl1-mesa-dev libgtk-3-dev
```

തുടർന്ന്:

```sh
git clone https://github.com/storytold/craft-anything && cd craft-anything
cargo run --release -p craft-anything                # ഡെസ്‌ക്‌ടോപ്പ് ആപ്പ്
cargo install --path apps/craft-anything-cli         # CLI, `craft-anything-cli` ആയി
craft-anything-cli doctor                            # ഇൻസ്റ്റാൾ, കോഡിംഗ് ഏജന്റുകൾ, എഞ്ചിനുകൾ എന്നിവ പരിശോധിക്കുന്നു
```

നിർമ്മാണത്തിന് നിങ്ങളുടെ കമ്പ്യൂട്ടറിൽ സൈൻ ഇൻ ചെയ്ത ഒരു കോഡിംഗ് ഏജന്റ് ആവശ്യമാണ് ([AI](#ai) കാണുക); എന്താണ് നഷ്ടമായതെന്ന് `doctor` പറയുന്നു.
കമാൻഡ് ലൈനിൽ നിന്ന് പുനർനിർമ്മിക്കുക (ചോദ്യങ്ങൾ ടെർമിനലിൽ ചോദിക്കുന്നു):

```sh
craft-anything-cli rebuild https://example.com "Recreate this website"
craft-anything-cli rebuild - "A snake game in Rust" --rounds 1
craft-anything-cli rebuild https://example.com "Make the header blue" --continue-in "<project folder>"
craft-anything-cli rebuild - "Add a contact form" --project-folder "<your folder>" --existing edit
```

പുതിയ പ്രോജക്റ്റുകൾ `Documents/Craft Anything`-ലേക്ക് പോകുന്നു (Settings → General-ൽ ഇത് മാറ്റുക). ഓരോ പ്രോജക്റ്റ് ഫോൾഡറിലും `craft.json` (അഭ്യർത്ഥന, ലക്ഷ്യം, നില, ചരിത്രം),
`capture/` (ലക്ഷ്യത്തിൽ നിന്ന് രേഖപ്പെടുത്തിയത്), `app/` (നിർമ്മിച്ച പ്രോജക്റ്റ്), `checks/` (ഒറിജിനലുമായുള്ള ഓരോ താരതമ്യവും),
`investigation.cany/` (തെളിവുകൾ), `inbox/` (തുറന്ന ചോദ്യങ്ങൾ) എന്നിവ അടങ്ങിയിരിക്കുന്നു.

നിങ്ങൾ തിരഞ്ഞെടുക്കുന്ന ഒരു ഫോൾഡറിലും പ്രോജക്റ്റ് ആരംഭിക്കാം (Start-ന് താഴെയുള്ള Choose a folder…, അല്ലെങ്കിൽ `--project-folder`).
അതിൽ ഇതിനകം ഫയലുകൾ ഉണ്ടെങ്കിൽ, അവ എന്താണെന്ന് നിങ്ങൾ പറയണം: ആപ്പ് തന്നെയാണോ, അങ്ങനെയെങ്കിൽ ബിൽഡർ അത് അവിടെത്തന്നെ എഡിറ്റ് ചെയ്യുന്നു,
അതോ തുടങ്ങാനുള്ള മെറ്റീരിയൽ ആണോ, അങ്ങനെയെങ്കിൽ അവയ്ക്കരികിൽ `app/`-ൽ ആപ്പ് നിർമ്മിക്കുന്നു (Settings → General-ന് ഉത്തരം ഓർമ്മിക്കാൻ കഴിയും).
Settings → General കൂടുതൽ ഫോൾഡറുകളിൽ നിന്നുള്ള പ്രോജക്റ്റുകളും ലിസ്റ്റ് ചെയ്യുന്നു; ഒരെണ്ണം നീക്കം ചെയ്യുന്നത് ലിസ്റ്റിൽ നിന്ന് മാത്രമേ ഒഴിവാക്കുകയുള്ളൂ.

## നിലവിലെ അവസ്ഥ

> [!IMPORTANT]
> **നിലവിലെ അവസ്ഥ:** Craft Anything പ്രാരംഭ ആൽഫ (early alpha) ഘട്ടത്തിലാണ്. ഇന്ന് എന്തൊക്കെ പ്രവർത്തിക്കുന്നു, എന്തൊക്കെ ഭാഗികമാണ്, അടുത്തത് എന്താണ്:
>
> - **ഇന്ന് പ്രവർത്തിക്കുന്നത്:** ഡെസ്‌ക്‌ടോപ്പ് ആപ്പ് (Simple, Advanced), CLI, MCP സെർവർ; ബിൽഡറായി Claude Code ഉപയോഗിച്ച് വെബ്‌സൈറ്റുകൾ, ആപ്പുകൾ, ഗെയിമുകൾ എന്നിവയ്ക്കുള്ള Study → Build → Check → Ready വർക്ക്ഫ്ലോ; മൂന്ന് സ്ക്രീൻ വീതികളിലുള്ള വെബ്‌സൈറ്റ് പരിശോധനകൾ; Unity, Unreal അല്ലെങ്കിൽ Godot എന്നിവയിലെ ഗെയിം പുനർനിർമ്മാണങ്ങൾ; Ghidra ഉപയോഗിച്ചുള്ള Deep മോഡ്; ജനറേറ്റ് ചെയ്ത ചിത്രങ്ങളും 3D മോഡലുകളും (ഓപ്റ്റ്-ഇൻ, നിങ്ങളുടെ സ്വന്തം fal.ai കീ); പ്ലഗിന്നുകൾ (MCP സെർവറുകൾ, കൂടാതെ `wasm-plugins` ഓപ്ഷനുള്ള ബിൽഡുകളിൽ WASM ഘടകങ്ങൾ).
> - **ഭാഗികമായി തയ്യാറായവ:** API കീകളും മറ്റ് കോഡിംഗ് ഏജന്റുകളും ഉപയോഗിച്ചുള്ള നിർമ്മാണം (നിർമ്മിച്ചു, ഇതുവരെ ലൈവായി പ്രവർത്തിപ്പിച്ചിട്ടില്ല), ആപ്പുകൾക്കും ഗെയിമുകൾക്കുമുള്ള പെരുമാറ്റ പരിശോധനകൾ, സ്റ്റാൻഡ്-ഇന്നുകൾക്കെതിരെ മാത്രം പരീക്ഷിച്ച ചില എഞ്ചിൻ ടൂളുകൾ.
> - **പുറത്തിറക്കിയവ:** Windows, macOS, Linux, FreeBSD എന്നിവയ്ക്കുള്ള ഇൻസ്റ്റാളറുകളോടുകൂടിയ പൊതു റിലീസുകൾ [Releases പേജിൽ](https://github.com/storytold/craft-anything/releases) പ്രസിദ്ധീകരിച്ചിട്ടുണ്ട്; അവ ഇപ്പോഴും ആൽഫയാണ്.
>
> [docs/STATUS.md](docs/STATUS.md)-ൽ വിശദാംശങ്ങളും ഓരോ ഭാഗവും എങ്ങനെ പരിശോധിച്ചുവെന്നും ഉണ്ട്,
> [docs/tool-status.md](docs/tool-status.md)-ൽ ടൂൾ-ബൈ-ടൂൾ ചെക്ക്‌ലിസ്റ്റും,
> [docs/ROADMAP.md](docs/ROADMAP.md)-ൽ ഓരോ ഇനത്തിന്റെയും പ്ലാനും ഉണ്ട്. ദയവായി പ്രശ്നങ്ങൾ ഫയൽ ചെയ്യുക, അല്ലെങ്കിൽ [Discord](https://discord.gg/artcraft)-ൽ എന്താണ് തകരാറിലായതെന്ന് ഞങ്ങളോട് പറയുക.

**ഉത്തരവാദിത്തത്തോടെയുള്ള ഉപയോഗം.** നിങ്ങളുടെ ഉടമസ്ഥതയിലുള്ളതോ പരിശോധിക്കാൻ അനുവാദമുള്ളതോ ആയ സോഫ്റ്റ്‌വെയറുകളിൽ Craft Anything ഉപയോഗിക്കുക. ഇത് ഒരിക്കലും DRM, ലോഗിനുകൾ അല്ലെങ്കിൽ ആന്റി-ചീറ്റ് എന്നിവ മറികടക്കുന്നില്ല. പുനർനിർമ്മാണങ്ങൾ തെളിവുകളിൽ നിന്ന് ലേഔട്ട്, ശൈലി, പെരുമാറ്റം എന്നിവ പുനഃസൃഷ്ടിക്കുന്നു; ലോഗോകൾ, ഫോട്ടോകൾ അല്ലെങ്കിൽ ടെക്സ്റ്റ് എന്നിവ നിങ്ങളുടേതാണെന്നോ നിങ്ങൾക്ക് അനുമതിയുണ്ടെന്നോ സ്ഥിരീകരിക്കാത്ത പക്ഷം അവ പകർത്തരുതെന്ന് ഏജന്റിനോട് നിർദ്ദേശിച്ചിട്ടുണ്ട്.

**ഡിപൻഡൻസികൾ ഇൻസ്റ്റാൾ ചെയ്യുന്നത് കോഡ് പ്രവർത്തിപ്പിക്കുന്നു.** ഒരു ബിൽഡർ ഒരു പ്രോജക്റ്റിന്റെ ഡിപൻഡൻസികൾ ഇൻസ്റ്റാൾ ചെയ്യുമ്പോൾ, കമാൻഡുകൾ നിങ്ങളുടെ കമ്പ്യൂട്ടറിൽ പ്രവർത്തിക്കുകയും, പാക്കേജുകൾ ഇൻസ്റ്റാൾ ചെയ്യുമ്പോൾ കോഡ് പ്രവർത്തിപ്പിക്കുകയും ചെയ്യാം. npm ഡിഫോൾട്ടായി ഓരോ പാക്കേജിന്റെയും ഇൻസ്റ്റാൾ സ്ക്രിപ്റ്റുകൾ പ്രവർത്തിപ്പിക്കുന്നു, കൂടാതെ Rust ബിൽഡ് സ്ക്രിപ്റ്റുകളും Python സോഴ്‌സ് പാക്കേജുകളും അവയുടെ സ്വന്തം സെറ്റപ്പ് കോഡ് പ്രവർത്തിപ്പിക്കുന്നു. ഈ പ്രോജക്റ്റിൽ ഇതുവരെ കണ്ടിട്ടില്ലാത്ത തരത്തിലുള്ള ഒരു കമാൻഡിന് മുമ്പ് Craft Anything ചോദിക്കുന്നു (`npm`, `cargo`…). `npm`-നായി "always allow" തിരഞ്ഞെടുക്കുന്നത് പിന്നീടുള്ള എല്ലാ npm കമാൻഡുകളെയും ചോദിക്കാതെ പ്രവർത്തിക്കാൻ അനുവദിക്കുന്നു, അതിനാൽ നിങ്ങൾ വിശ്വസിക്കുന്ന ഡിപൻഡൻസികളുള്ള ഒരു പ്രോജക്റ്റിനായി മാത്രം അങ്ങനെ ചെയ്യുക. ഇൻസ്റ്റാൾ സ്ക്രിപ്റ്റുകൾ ഇല്ലാതെ npm പാക്കേജുകൾ ഇൻസ്റ്റാൾ ചെയ്യാൻ, `npm install --ignore-scripts` പ്രവർത്തിപ്പിക്കുക.

## ഡൗൺലോഡുകൾ

GitHub-ൽ, [ഏറ്റവും പുതിയ റിലീസിൽ (latest release)](https://github.com/storytold/craft-anything/releases/latest) താഴെ ലിസ്റ്റ് ചെയ്തിട്ടുള്ള എല്ലാ ബിൽഡുകളും ഉണ്ട്, കൂടാതെ [എല്ലാ റിലീസുകളിലും (all releases)](https://github.com/storytold/craft-anything/releases) മുൻ പതിപ്പുകളും അവയുടെ കുറിപ്പുകളും ഉണ്ട്. ഫയൽ നാമങ്ങളിലെ `<ver>` എന്നത് പതിപ്പ് നമ്പറാണ്, കൂടാതെ `SHA256SUMS.txt` ഓരോ ഫയലിനുമുള്ള ചെക്ക്സം പട്ടികപ്പെടുത്തുന്നു.

### Windows

| ബിൽഡ് | ഇൻസ്റ്റാളർ | പോർട്ടബിൾ |
|---|---|---|
| x64 (64-ബിറ്റ് Intel/AMD) | `craft-anything-<ver>-windows-x64.msi` | `craft-anything-<ver>-windows-x64-portable.zip` |
| arm64 (Snapdragon-ഉം മറ്റ് ARM PC-കളും) | `craft-anything-<ver>-windows-arm64.msi` | `craft-anything-<ver>-windows-arm64-portable.zip` |

ഇൻസ്റ്റാളറുകളും എക്സിക്യൂട്ടബിളുകളും കോഡ്-സൈൻ ചെയ്തവയാണ്. പോർട്ടബിൾ സിപ്പ് അതിന്റെ ക്രമീകരണങ്ങൾ ആപ്പിന് അടുത്തായി സൂക്ഷിക്കുന്നു.

### macOS

| ബിൽഡ് | ഫയൽ | കുറിപ്പുകൾ |
|---|---|---|
| ആപ്പ്, യൂണിവേഴ്സൽ (Apple silicon + Intel) | `craft-anything-<ver>-macos-universal.dmg` | സൈൻ ചെയ്തതും നോട്ടറൈസ് ചെയ്തതും |
| കമാൻഡ്-ലൈൻ ടൂൾ, യൂണിവേഴ്സൽ | `craft-anything-cli-<ver>-macos-universal.zip` | സൈൻ ചെയ്തതും നോട്ടറൈസ് ചെയ്തതും; macOS ഇത് ബ്ലോക്ക് ചെയ്യുകയാണെങ്കിൽ താഴെ കാണുക |

0.2.0-ന് ശേഷമുള്ള പതിപ്പുകളിൽ ആപ്പിൽ തന്നെ കമാൻഡ്-ലൈൻ ടൂൾ ഉൾപ്പെടുന്നു, അതിനാൽ ബിൽഡുകൾക്ക് പ്രത്യേക സിപ്പ് ആവശ്യമില്ല. ആപ്പ് ഇല്ലാതെ കമാൻഡ് ലൈൻ ഉപയോഗിക്കാൻ മാത്രമേ നിങ്ങൾക്ക് ഇത് ആവശ്യമുള്ളൂ.

സിപ്പിന്റെ ബ്രൗസർ ഡൗൺലോഡ് "Apple could not verify craft-anything-cli" എന്ന് പറഞ്ഞ് തടസ്സപ്പെട്ടേക്കാം (ഒറ്റയ്ക്കുള്ള ഒരു പ്രോഗ്രാമിന് അതിന്റെ നോട്ടറൈസേഷൻ കൂടെ കൊണ്ടുപോകാൻ കഴിയില്ല, അതിനാൽ macOS-ന് അത് ഓൺലൈനിൽ പരിശോധിക്കേണ്ടതുണ്ട്). ടെർമിനലിൽ നിന്നുള്ള ഡൗൺലോഡ് ഈ രീതിയിൽ പരിശോധിക്കപ്പെടുന്നില്ല, അതിനാൽ പകരം ഇത് ഉപയോഗിക്കുക:

```sh
ver=0.2.0   # നിങ്ങൾക്ക് ആവശ്യമുള്ള പതിപ്പിലേക്ക് ഇത് മാറ്റുക
curl -fLO "https://github.com/storytold/craft-anything/releases/download/v$ver/craft-anything-cli-$ver-macos-universal.zip"
ditto -x -k "craft-anything-cli-$ver-macos-universal.zip" .
mkdir -p ~/.local/bin
mv "craft-anything-cli-$ver-macos-universal/craft-anything-cli" ~/.local/bin/
~/.local/bin/craft-anything-cli --version
```

ഇത് വെറും `craft-anything-cli` ആയി പ്രവർത്തിപ്പിക്കാൻ, നിങ്ങളുടെ `PATH`-ലേക്ക് `~/.local/bin` ചേർക്കുക.

നിങ്ങളുടെ പക്കൽ ഇതിനകം ബ്ലോക്ക് ചെയ്ത പകർപ്പ് ഉണ്ടെങ്കിൽ, Done അമർത്തുക (Move to Bin അല്ല), തുടർന്ന് `xattr -d com.apple.quarantine <path to craft-anything-cli>` പ്രവർത്തിപ്പിക്കുക, അല്ലെങ്കിൽ System Settings → Privacy & Security → Open Anyway-ൽ ഇത് അനുവദിക്കുക.

#### ഒരു Mac ഡൗൺലോഡ് സൈൻ ചെയ്തതും നോട്ടറൈസ് ചെയ്തതുമാണെന്ന് പരിശോധിക്കുന്നു

ഓരോ Mac റിലീസും ഒരു Developer ID സർട്ടിഫിക്കറ്റ് ഉപയോഗിച്ച് സൈൻ ചെയ്തതും Apple നോട്ടറൈസ് ചെയ്തതുമാണ്. ഒരു ഡൗൺലോഡ് സ്വയം പരിശോധിക്കാൻ, ടെർമിനലിൽ ഇവ പ്രവർത്തിപ്പിക്കുക (`<ver>` എന്നതിന് പകരം പതിപ്പും പാതകൾക്ക് പകരം നിങ്ങളുടെ പാതകളും നൽകുക):

```sh
# ഡിസ്ക് ഇമേജ്: "accepted" എന്നും "source=Notarized Developer ID" എന്നും വരുന്നത് ഇത് വിജയിച്ചുവെന്ന് അർത്ഥമാക്കുന്നു
spctl --assess --type open --context context:primary-signature -v "craft-anything-<ver>-macos-universal.dmg"
# നോട്ടറൈസേഷൻ ടിക്കറ്റ് ഘടിപ്പിച്ചിരിക്കുന്നു: "The validate action worked!" എന്ന് പ്രിന്റ് ചെയ്യുന്നു
xcrun stapler validate "craft-anything-<ver>-macos-universal.dmg"

# ഡിസ്ക് ഇമേജ് തുറന്നതിന് ശേഷം ആപ്പ്: സിഗ്നേച്ചർ പരിശോധിച്ചുറപ്പിക്കണം
codesign --verify --deep --strict --verbose=2 "/Volumes/<disk image name>/Craft Anything.app"
spctl --assess --type execute --verbose "/Volumes/<disk image name>/Craft Anything.app"

# കമാൻഡ്-ലൈൻ ടൂൾ: ഒരു വെറും പ്രോഗ്രാമിന് ടിക്കറ്റ് കൊണ്ടുപോകാൻ കഴിയില്ല, അതിനാൽ macOS ഇത് ഓൺലൈനിൽ പരിശോധിക്കുന്നു
codesign --verify --strict --verbose=2 ~/.local/bin/craft-anything-cli
codesign -dv --verbose=4 ~/.local/bin/craft-anything-cli 2>&1 | grep Authority
```

`Authority` വരികളിൽ ഒരു "Developer ID Application" സർട്ടിഫിക്കറ്റിന്റെ പേര് ഉണ്ടായിരിക്കണം. ഒരു പരിശോധന പരാജയപ്പെടുകയാണെങ്കിൽ, ഫയൽ പ്രവർത്തിപ്പിക്കരുത്; ഔട്ട്‌പുട്ടും റിലീസ് ടാഗും സഹിതം അത് റിപ്പോർട്ട് ചെയ്യുക.

### Linux

| ഫോർമാറ്റ് | x86_64 | aarch64 (ARM64) | കുറിപ്പുകൾ |
|---|---|---|---|
| AppImage | `craft-anything-<ver>-linux-x86_64.AppImage` | `craft-anything-<ver>-linux-aarch64.AppImage` | എവിടെയും പ്രവർത്തിക്കുന്നു; [AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate) (`.zsync` ഫയലുകൾ) ഉപയോഗിച്ച് സ്വയം അപ്‌ഡേറ്റ് ചെയ്യുന്നു |
| Flatpak | `craft-anything-<ver>-linux-x86_64.flatpak` | `craft-anything-<ver>-linux-aarch64.flatpak` | സാൻഡ്‌ബോക്‌സ് ചെയ്‌തിരിക്കുന്നതിനാൽ, വെബ്‌സൈറ്റുകൾ പഠിക്കാൻ ആവശ്യമായ ബ്രൗസർ നിങ്ങളുടെ കമ്പ്യൂട്ടറിൽ ആരംഭിക്കാനോ, നിർമ്മാണത്തിന് ആവശ്യമായ നിങ്ങളുടെ കമ്പ്യൂട്ടറിന്റെ കംപൈലറുകളും ടൂൾചെയിനുകളും (Rust, ഒരു C കംപൈലർ, Unity അല്ലെങ്കിൽ Unreal) ഉപയോഗിക്കാനോ കഴിയില്ല: അവയ്ക്കായി മറ്റൊരു പാക്കേജ് ഉപയോഗിക്കുക; `flatpak install --user <file>` |
| Debian/Ubuntu | `craft-anything-<ver>-linux-x86_64.deb` | `craft-anything-<ver>-linux-aarch64.deb` | |
| Fedora/RHEL/openSUSE | `craft-anything-<ver>-linux-x86_64.rpm` | `craft-anything-<ver>-linux-aarch64.rpm` | |
| Tarball | `craft-anything-<ver>-linux-x86_64.tar.gz` | `craft-anything-<ver>-linux-aarch64.tar.gz` | എവിടെയും അൺപാക്ക് ചെയ്യുക |

RISC-V (riscv64) ബിൽഡുകൾ `craft-anything-<ver>-linux-riscv64.tar.gz`, `craft-anything-<ver>-linux-riscv64.deb`, `craft-anything-<ver>-linux-riscv64.rpm` എന്നിങ്ങനെ ലഭ്യമാണ്.

AppImage-ൽ CLI-യും ഉണ്ട്: `<AppImage> --cli <command>` പ്രവർത്തിപ്പിക്കുക (ഉദാഹരണത്തിന് ഒരു MCP ക്ലയന്റിനായി `<AppImage> --cli mcp`), അല്ലെങ്കിൽ AppImage-ലേക്ക് `craft-anything-cli` എന്ന പേരിൽ ഒരു ലിങ്ക് ഉണ്ടാക്കി അത് പ്രവർത്തിപ്പിക്കുക.

### FreeBSD

നിലവിൽ പിന്തുണയ്ക്കുന്ന ഏറ്റവും കുറഞ്ഞ FreeBSD പതിപ്പ് 15.1 ആണ്. നിലവിലുള്ള പ്രീബിൽറ്റ് ആർക്കൈവുകൾ FreeBSD 15.1-STABLE-നെ അടിസ്ഥാനമാക്കിയാണ് നിർമ്മിച്ചിരിക്കുന്നത്; പഴയ FreeBSD പതിപ്പുകൾ പിന്തുണയ്ക്കുന്നില്ല.

| ബിൽഡ് | ഫയൽ |
|---|---|
| x86_64 | `craft-anything-<ver>-freebsd-x86_64.tar.gz` |
| aarch64 (ARM64) | `craft-anything-<ver>-freebsd-aarch64.tar.gz` |

### Web (WebAssembly)

| ബിൽഡ് | ഫയൽ | കുറിപ്പുകൾ |
|---|---|---|
| ബ്രൗസർ വ്യൂവർ | `craft-anything-web-<ver>.zip` | ഒരു ഫയൽ എന്താണെന്ന് ബ്രൗസറിൽ തന്നെ പറയുന്നു (ഫയൽ ഒരിക്കലും അതിൽ നിന്ന് പുറത്തുപോകുന്നില്ല); ഏതെങ്കിലും സ്റ്റാറ്റിക് വെബ് സെർവറിൽ ഫോൾഡർ ഹോസ്റ്റ് ചെയ്യുക ([packaging/web/README.md](packaging/web/README.md)) |

<br>

<p align="center">
  <a href="https://discord.gg/artcraft"><img alt="Discord-ലെ ArtCraft കമ്മ്യൂണിറ്റിയിൽ ചേരുക" src="https://img.shields.io/badge/Join%20us%20on%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" height="40"></a>
</p>

<h3 align="center">ഞങ്ങളോടൊപ്പം വന്ന് കാര്യങ്ങൾ നിർമ്മിക്കൂ</h3>

<p align="center">
  എല്ലാത്തരം കലാകാരന്മാരും ഒത്തുചേരുന്ന ഇടമാണ് ഞങ്ങളുടെ Discord: പെയിന്റ് ചെയ്യുന്നവർ, ഷൂട്ട് ചെയ്യുന്നവർ, വരയ്ക്കുന്നവർ, ഫിലിം എഡിറ്റ് ചെയ്യുന്നവർ,
  ടൈപ്പ് സെറ്റ് ചെയ്യുന്നവർ, തങ്ങൾക്ക് എന്താണ് നിർമ്മിക്കാൻ ഇഷ്ടമെന്ന് ഇപ്പോഴും കണ്ടെത്താൻ ശ്രമിക്കുന്നവർ. നിങ്ങൾ ചെയ്തുകൊണ്ടിരിക്കുന്ന കാര്യങ്ങൾ പങ്കിടുക,
  സഹായം ചോദിക്കുക, എന്താണ് തകരാറിലായതെന്ന് ഞങ്ങളോട് പറയുക, അല്ലെങ്കിൽ ഈ ടൂളുകൾക്ക് എന്ത് ചെയ്യാൻ കഴിയണമെന്നാണ് നിങ്ങൾ ആഗ്രഹിക്കുന്നതെന്ന് പറയുക.
  നിങ്ങളുടെ മാധ്യമം എന്തുതന്നെയായാലും, നിങ്ങൾ ഇതിൽ എത്രകാലമായി ഉണ്ടായിരുന്നാലും, നിങ്ങൾക്ക് ഇവിടേക്ക് സ്വാഗതം.
</p>

<p align="center">
  <a href="https://discord.gg/artcraft"><b>discord.gg/artcraft</b></a> ·
  <a href="https://getartcraft.com/">getartcraft.com</a> ·
  <a href="https://getartcraft.com/apps">ക്രാഫ്റ്റിംഗ് ആപ്പുകൾ</a> ·
  <a href="https://github.com/storytold/craft-anything">Craft Anything</a>
</p>

---

## ക്രാഫ്റ്റ് ആപ്പ് സ്യൂട്ട് (The Craft App Suite)

| | ആപ്പ് | ഇത് എന്തിനാണ് | കോഡ് | കൂടുതൽ അറിയുക |
|:-:|---|---|---|---|
| <img src="https://raw.githubusercontent.com/storytold/photocraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.photocraft.png" alt="" width="32" height="32"> | **PhotoCraft** | ഇമേജ് എഡിറ്റിംഗ്: ലെയറുകൾ, മാസ്കുകൾ, ടൈപ്പ്, യഥാർത്ഥ PSD ഫയലുകൾ | [GitHub](https://github.com/storytold/photocraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/photocraft) |
| <img src="https://raw.githubusercontent.com/storytold/vectorcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.vectorcraft.png" alt="" width="32" height="32"> | **VectorCraft** | വെക്റ്റർ ഇല്ലസ്ട്രേഷൻ | [GitHub](https://github.com/storytold/vectorcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/vectorcraft) |
| <img src="https://raw.githubusercontent.com/storytold/filmcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.filmcraft.png" alt="" width="32" height="32"> | **FilmCraft** | വീഡിയോ എഡിറ്റിംഗ്, നിറം, ശബ്ദം | [GitHub](https://github.com/storytold/filmcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/filmcraft) |
| <img src="https://raw.githubusercontent.com/storytold/lightcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.lightcraft.png" alt="" width="32" height="32"> | **LightCraft** | ഫോട്ടോ ലൈബ്രറിയും റോ (raw) ഡെവലപ്‌മെന്റും | [GitHub](https://github.com/storytold/lightcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/lightcraft) |
| <img src="https://raw.githubusercontent.com/storytold/pdfcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.pdfcraft.png" alt="" width="32" height="32"> | **PdfCraft** | PDF-കൾ വായിക്കൽ, ക്രമീകരിക്കൽ, സംരക്ഷിക്കൽ | [GitHub](https://github.com/storytold/pdfcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/pdfcraft) |
| <img src="https://raw.githubusercontent.com/storytold/effectcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.effectcraft.png" alt="" width="32" height="32"> | **EffectCraft** | മോഷൻ ഗ്രാഫിക്സും വിഷ്വൽ ഇഫക്റ്റുകളും | [GitHub](https://github.com/storytold/effectcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/effectcraft) |
| <img src="https://raw.githubusercontent.com/storytold/designcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.designcraft.png" alt="" width="32" height="32"> | **DesignCraft** | പേജ് ലേഔട്ടും പ്രസിദ്ധീകരണവും | [GitHub](https://github.com/storytold/designcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/designcraft) |
| <img src="https://raw.githubusercontent.com/storytold/figcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.figcraft.png" alt="" width="32" height="32"> | **FigCraft** | ഇന്റർഫേസ് ഡിസൈനും പ്രോട്ടോടൈപ്പിംഗും | [GitHub](https://github.com/storytold/figcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/figcraft) |
| <img src="https://raw.githubusercontent.com/storytold/wordcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.wordcraft.png" alt="" width="32" height="32"> | **WordCraft** | വേഡ് പ്രോസസ്സിംഗും ഡോക്യുമെന്റുകളും | [GitHub](https://github.com/storytold/wordcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/wordcraft) |
| <img src="https://raw.githubusercontent.com/storytold/soundcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.soundcraft.png" alt="" width="32" height="32"> | **SoundCraft** | ഓഡിയോ റെക്കോർഡിംഗും എഡിറ്റിംഗും | [GitHub](https://github.com/storytold/soundcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/soundcraft) |
| <img src="https://raw.githubusercontent.com/storytold/deckcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.deckcraft.png" alt="" width="32" height="32"> | **DeckCraft** | പ്രസന്റേഷനുകളും സ്ലൈഡ് ഡെക്കുകളും | [GitHub](https://github.com/storytold/deckcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/deckcraft) |
| <img src="https://raw.githubusercontent.com/storytold/cadcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.cadcraft.png" alt="" width="32" height="32"> | **CADCraft** | കമ്പ്യൂട്ടർ-എയ്ഡഡ് ഡിസൈൻ | [GitHub](https://github.com/storytold/cadcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/cadcraft) |
| <img src="https://raw.githubusercontent.com/storytold/gridcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.gridcraft.png" alt="" width="32" height="32"> | **GridCraft** | സ്പ്രെഡ്ഷീറ്റുകളും ഡാറ്റയും | [GitHub](https://github.com/storytold/gridcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/gridcraft) |
| <img src="https://raw.githubusercontent.com/storytold/texturecraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.texturecraft.png" alt="" width="32" height="32"> | **TextureCraft** | 3D ടെക്സ്ചർ പെയിന്റിംഗ് | [GitHub](https://github.com/storytold/texturecraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/texturecraft) |
| <img src="https://raw.githubusercontent.com/storytold/materialcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.materialcraft.png" alt="" width="32" height="32"> | **MaterialCraft** | നോഡ്-അധിഷ്ഠിത പ്രൊസീജറൽ മെറ്റീരിയലുകൾ | [GitHub](https://github.com/storytold/materialcraft) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/materialcraft) |
| <img src="https://raw.githubusercontent.com/storytold/craft-anything/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.craft-anything.png" alt="" width="32" height="32"> | **Craft Anything** | ഏതൊരു സോഫ്റ്റ്‌വെയറും എങ്ങനെ പ്രവർത്തിക്കുന്നുവെന്ന് കാണുക, തുടർന്ന് നിങ്ങളുടേത് നിർമ്മിക്കുക | [GitHub](https://github.com/storytold/craft-anything) | [വെബ്‌സൈറ്റ്](https://getartcraft.com/apps/craft-anything) |
| <img src="https://raw.githubusercontent.com/tangency-labs/solidcraft/main/assets/icons/app/linux/exports/hicolor/64x64/apps/io.tangencylabs.solidcraft.png" alt="" width="32" height="32"> | **SolidCraft** | Tangency Labs-ന്റെ പാരാമെട്രിക് 3D CAD (കമ്മ്യൂണിറ്റി ആപ്പ്) | [GitHub](https://github.com/tangency-labs/solidcraft) | |


## ലൈസൻസും കടപ്പാടും

നിങ്ങളുടെ ഇഷ്ടാനുസരണം [MIT](LICENSE-MIT) അല്ലെങ്കിൽ [Apache-2.0](LICENSE-APACHE) പ്രകാരം Craft Anything ഡ്യുവൽ-ലൈസൻസ് ചെയ്തിരിക്കുന്നു.
പകർപ്പവകാശം (c) 2026 ArtCraft ടീമും Craft Anything സംഭാവകരും ([CONTRIBUTORS.md](CONTRIBUTORS.md)). ആവശ്യമായ അറിയിപ്പുകൾ [NOTICE](NOTICE)-ൽ ഉണ്ട്.

ബണ്ടിൽ ചെയ്ത ഫോണ്ടുകൾ, ഐക്കണുകൾ, ചിത്രങ്ങൾ, മറ്റ് അസറ്റുകൾ എന്നിവ അവയുടെ സ്വന്തം ഓപ്പൺ ലൈസൻസുകൾ നിലനിർത്തുന്നു; ഓരോന്നും [ATTRIBUTION.md](ATTRIBUTION.md)-ൽ അതിന്റെ രചയിതാവ്, ഉറവിടം, ലൈസൻസ് എന്നിവ സഹിതം പട്ടികപ്പെടുത്തിയിട്ടുണ്ട്.

അവയ്ക്കായി നിർമ്മിച്ച സാമ്പിൾ പ്രോജക്റ്റുകൾ സ്ക്രീൻഷോട്ടുകൾ കാണിക്കുന്നു: example.com, ഒരു സ്നേക്ക് ഗെയിം, ഒരു ചെറിയ കാൽക്കുലേറ്റർ പ്രോഗ്രാം എന്നിവ.

[`docs/brand/`](docs/brand/)-ലുള്ള ArtCraft പേര്, വേഡ്‌മാർക്ക്, ലോഗോകൾ എന്നിവ ArtCraft ടീമിന്റെ വ്യാപാരമുദ്രകളാണ്, അവ ഈ ലൈസൻസിന്റെ പരിധിയിൽ വരുന്നില്ല. [`docs/brand/LICENSE-brand.txt`](docs/brand/LICENSE-brand.txt) പ്രകാരം, മാറ്റം വരുത്താതെ, ഈ റിപ്പോസിറ്ററിയുടെയും Craft Anything-ന്റെയും ഭാഗമായി മാത്രമേ അവ ഉപയോഗിക്കാൻ പാടുള്ളൂ. ഫോർക്കുകളും മാറ്റം വരുത്തിയ പതിപ്പുകളും അവ നീക്കം ചെയ്യണം.

<p align="center">
  <a href="https://getartcraft.com/"><img alt="ArtCraft" src="docs/brand/artcraft-mark.svg" width="28"></a><br>
  <sub><a href="https://getartcraft.com/">ArtCraft</a> ടീമും കമ്മ്യൂണിറ്റിയും നിർമ്മിച്ചത്.</sub>
</p>
