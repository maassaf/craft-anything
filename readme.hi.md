<p align="center">
  <a href="https://getartcraft.com/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/brand/artcraft-logo-white.svg">
      <img alt="ArtCraft" src="docs/brand/artcraft-logo.svg" width="200">
    </picture>
  </a>
</p>

<p align="center">
  <img src="assets/app-icon/hicolor/256x256/apps/ai.storyteller.craft-anything.png" width="128" height="128" alt="Craft Anything आइकन: एक नीली टाइल पर उत्कीर्ण काला कौवा">
</p>

<h1 align="center">Craft Anything</h1>

<p align="center">
  <a href="README.md">English</a> · <b>हिन्दी</b> · <a href="README.ml">മലയാളം</a> · <a href="README.gj">ગુજરાતી</a> · <a href="README.ja.md">日本語</a> · <a href="README.zh.md">简体中文</a> · <a href="README.zh-hant.md">繁體中文</a> · <a href="README.ko.md">한국어</a> · <a href="README.es.md">Español</a> · <a href="README.fr.md">Français</a> · <a href="README.it.md">Italiano</a> · <a href="README.vi.md">Tiếng Việt</a> · <a href="README.pt.md">Português</a> · <a href="README.th.md">ไทย</a> · <a href="README.tr.md">Türkçe</a>
</p>

<p align="center">
  <b>देखें कि कोई भी वेबसाइट, ऐप या गेम कैसे काम करता है, फिर AI से अपना खुद का संस्करण बनवाएं; शुद्ध Rust में बना एक ओपन-सोर्स, क्लीन-रूम इंजन।</b><br>
  इसे किसी लक्ष्य (target) की ओर इंगित करें, बताएं कि आपको क्या चाहिए, और यह वास्तविक निरीक्षण टूल (inspection tools) के साथ मूल का अध्ययन करता है,<br>
  एक कोडिंग एजेंट से नया प्रोजेक्ट बनवाता है, परिणाम की मूल से तुलना करता है और उसे परिष्कृत करता है।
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
  <a href="https://discord.gg/artcraft"><img alt="Discord पर ArtCraft समुदाय से जुड़ें" src="https://img.shields.io/badge/Join%20us%20on%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" height="40"></a>
</p>

<p align="center">
  <a href="#डाउनलोड"><b>Craft Anything डाउनलोड करें</b></a> ·
  <a href="https://getartcraft.com/">ArtCraft</a> ·
  <a href="https://getartcraft.com/apps">सभी क्राफ्टिंग ऐप्स</a>
</p>

<br>

<p align="center">
  <img src="docs/images/project-website.png" alt="Craft Anything में एक वेबसाइट प्रोजेक्ट: जांच सूची दिखाती है कि अभी क्या मेल नहीं खाता और प्रत्येक पृष्ठ कितना समान है, बिल्डर कहता है कि उसका संस्करण तैयार है, एक अनुमोदन कार्ड कमांड चलाने से पहले पूछता है, और योजना चार में से दो चरण पूरे दिखाती है" width="100%">
  <br>
  <sub>एक वेबसाइट प्रोजेक्ट: प्रत्येक जांच बताती है कि बिल्ड कितना समान है, आप नियमों से बाहर की किसी भी चीज़ को स्वीकृति देते हैं, और योजना दिखाती है कि क्या बचा है।</sub>
</p>

> [!NOTE]
> **ArtCraft जीवन के हर क्षेत्र के कलाकारों का एक समुदाय है।** चित्रकार, फोटोग्राफर,
> फिल्म निर्माता, चित्रकार (illustrators), डिजाइनर, एनिमेटर, शौकिया लोग, और वे लोग जिन्होंने पिछले हफ्ते ही पेंसिल उठाई है।
> यदि आप चीज़ें बनाते हैं, तो आप हम में से एक हैं। **[Discord पर आकर नमस्ते कहें](https://discord.gg/artcraft)।**

<p align="center">
  <a href="#यह-कैसे-काम-करता-है">यह कैसे काम करता है</a> ·
  <a href="#इसे-उपयोग-करने-के-दो-तरीके">उपयोग के दो तरीके</a> ·
  <a href="#ai">AI</a> ·
  <a href="#एजेंट्स-के-लिए-निर्मित">एजेंट्स</a> ·
  <a href="#हुड-के-नीचे-तकनीकी-विवरण">तकनीकी विवरण</a> ·
  <a href="#शुरुआत-करें">शुरुआत करें</a> ·
  <a href="#स्थिति">स्थिति</a> ·
  <a href="#डाउनलोड">डाउनलोड</a> ·
  <a href="https://discord.gg/artcraft">Discord</a>
</p>

<br>

<table>
  <tr>
    <td width="25%" valign="top">
      <h3>🔍 कुछ भी अध्ययन करें</h3>
      वेबसाइटें, डेस्कटॉप ऐप्स, फोन ऐप्स, गेम्स और फाइलें: वास्तविक निरीक्षण टूल यह पता लगाते हैं कि वे कैसे बने हैं और क्या करते हैं, हर उत्तर के पीछे प्रमाण के साथ।
    </td>
    <td width="25%" valign="top">
      <h3>🛠️ अपना खुद का बनाएं</h3>
      बताएं कि आपको क्या चाहिए ("इस वेबसाइट को फिर से बनाएं", "Rust में इस गेम के गेमप्ले को फिर से बनाएं") और एक कोडिंग एजेंट आपके द्वारा मांगे गए स्टैक में एक नया प्रोजेक्ट बनाता है।
    </td>
    <td width="25%" valign="top">
      <h3>✅ जांचा गया, अनुमानित नहीं</h3>
      प्रत्येक बिल्ड की तुलना मूल से की जाती है (तीन स्क्रीन चौड़ाइयों पर पृष्ठ, गेम का अपना स्व-परीक्षण, ऐप के रन) और तब तक परिष्कृत किया जाता है जब तक वह करीब न आ जाए।
    </td>
    <td width="25%" valign="top">
      <h3>🤖 एजेंट के लिए तैयार</h3>
      320 टूल, प्रत्येक एक CLI कमांड और एक MCP टूल है, ताकि कोई भी एजेंट उसी इंजन को चला सके जिसका ऐप उपयोग करता है। निरीक्षण के लिए किसी AI की आवश्यकता नहीं है।
    </td>
  </tr>
</table>

<br>

## यह कैसे काम करता है

Craft Anything को किसी लक्ष्य की ओर इंगित करें, बताएं कि आपको क्या चाहिए, और Start दबाएं। यह चार चरणों में काम करता है,
और जब कोई निर्णय आपका होता है तो आपसे सरल शब्दों में पूछता है:

1. **अध्ययन (Study):** मूल का निरीक्षण करें: हर चौड़ाई पर इसके पृष्ठ, इसका कोड, इसकी फाइलें, यह कैसे चलता है।
2. **निर्माण (Build):** एक कोडिंग एजेंट एक नया प्रोजेक्ट बनाता है, उस भाषा, फ्रेमवर्क या इंजन में जिसका नाम आपके अनुरोध में है (या एक समझदार डिफ़ॉल्ट में)।
3. **जांच (Check):** बिल्ड की मूल से तुलना करें और सूचीबद्ध करें कि अभी क्या मेल नहीं खाता है।
4. **तैयार (Ready):** परिणाम खोलें, खेलें या पूर्वावलोकन करें, या बदलाव के लिए कहें और यह इसे परिष्कृत करेगा।

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/images/make.png" alt="Make स्क्रीन: फिर से बनाने के लिए एक वेबसाइट, ऐप या गेम चुनें, पता टाइप करें, Clean room या Deep चुनें, बताएं कि आपको क्या चाहिए और Start दबाएं" width="100%"><br>
      <sub><b>Make:</b> चुनें कि क्या फिर से बनाना है, बताएं कि आपको क्या चाहिए, Start दबाएं।</sub>
    </td>
    <td width="50%" valign="top">
      <img src="docs/images/project-game.png" alt="एक पूर्ण स्नेक गेम प्रोजेक्ट जिसके सभी चरण पूरे हो चुके हैं और गेम खेलने का बटन है" width="100%"><br>
      <sub><b>Ready:</b> गेम खेलें, या नीचे बदलाव के लिए कहें।</sub>
    </td>
  </tr>
</table>

## इसे उपयोग करने के दो तरीके

- **सरल (Simple - डिफ़ॉल्ट):** "आप क्या बनाना चाहते हैं?" एक वेबसाइट, ऐप या गेम चुनें, उसका वर्णन करें,
  Start दबाएं। एक प्रोजेक्ट पृष्ठ चार चरण (Study → Build → Check → Ready), सरल शब्दों में एजेंट क्या कर रहा है,
  प्रश्न और अनुमोदन कार्ड, परिणाम कितना समान है, और परिणाम या उसके फ़ोल्डर को खोलने के लिए बटन दिखाता है। नीचे दिए गए बॉक्स में बदलाव के लिए कहें।
  "Just look inside" (बस अंदर देखें) बिना कुछ बनाए प्रश्नों के लिए एक लक्ष्य खोलता है (Deep मोड में)।
- **उन्नत (Advanced):** संपूर्ण कार्यक्षेत्र (workbench): हर टूल (Ctrl/Cmd+K), फ़ंक्शंस, स्ट्रिंग्स, स्यूडो-C (pseudo-C),
  डिसअसेंबली, हेक्स, कॉल ग्राफ, प्रमाण, अज्ञात, जॉब्स, लॉग और एजेंट कंसोल।

दोनों मोड एक ही इंजन को चलाते हैं।

## क्लीन रूम (Clean room) या डीप (Deep)

- **क्लीन रूम (डिफ़ॉल्ट):** मूल के अंदर कुछ भी नहीं पढ़ा जाता है, न उसका कोड, न फाइलें और न ही पेज सोर्स।
  Craft Anything उसी पर काम करता है जो आप देख सकते हैं: आपके द्वारा जोड़े गए चित्र, वेबसाइट जैसी एक विज़िटर को दिखती है
  (स्क्रीनशॉट, दृश्यमान टेक्स्ट, मापा गया लेआउट, रंग, फ़ॉन्ट और स्पेसिंग, खोले गए मेनू)
  और, जब आप अनुमति देते हैं, तो ऐप की विंडो की एक तस्वीर। अंदर झांकने वाले टूल अस्वीकार कर दिए जाते हैं
  और बताते हैं कि Deep मोड कैसे चालू करें।
- **डीप (Deep):** आपके निजी उपयोग के लिए हर टूल का उपयोग किया जाता है। बिल्ट-इन इंजन (और इंस्टॉल होने पर Ghidra) के साथ किसी प्रोग्राम के कोड और फाइलों को पढ़ा जाता है,
  वेबसाइट की JavaScript पढ़ी जाती है और उसके स्टार्ट पेज पर नज़र रखी जाती है, और बिल्डर उन सभी का उपयोग कर सकता है।

क्लीन रूम इस बारे में एक नियम है कि Craft Anything क्या प्रदान करता है और क्या अस्वीकार करता है। यह ऑपरेटिंग-सिस्टम सैंडबॉक्स नहीं है:
यह आपके कंप्यूटर को अलग नहीं करता है। आपके द्वारा चलाया जाने वाला कोडिंग एजेंट अभी भी आपके रूप में कार्य करता है, और वह क्या पढ़, लिख या चला सकता है
यह उसकी अपनी अनुमतियों पर निर्भर करता है। Craft Anything किसी एजेंट के अपने किन टूल को अस्वीकार कर सकता है, यह एजेंट के अनुसार भिन्न होता है;
चैट और प्रश्नों में Claude Code के टूल के लिए, [`docs/claude-code.md`](docs/claude-code.md) देखें।

टाइटल बार या Settings में स्विच करें, `settings_set deep_mode true` के साथ, या एक CLI रन के लिए
`--deep` (या `--clean-room`) के साथ।

<p align="center">
  <img src="docs/images/workbench.png" alt="उन्नत कार्यक्षेत्र: एक फ़ंक्शन सूची, चयनित फ़ंक्शन का स्यूडो-C, एक टूल कॉल के साथ प्रश्न का उत्तर देता एजेंट, और प्रमाण बहीखाता" width="100%">
  <br>
  <sub><b>उन्नत (Advanced):</b> फ़ंक्शंस, स्यूडो-C, एजेंट और हर उत्तर के पीछे का प्रमाण।</sub>
</p>

## AI

निर्माण के लिए आपके कंप्यूटर पर एक कोडिंग एजेंट की आवश्यकता होती है। **Claude Code** सबसे पहले समर्थित है: Craft
Anything आपके अपने, अपरिवर्तित `claude` प्रोग्राम को चलाता है, जो आपके अपने साइन-इन का उपयोग करता है; Craft Anything
आपके खाते को कभी नहीं देखता या संभालता है। इसका आपका उपयोग Anthropic के साथ आपके अपने समझौते के अंतर्गत आता है।
कैसे और क्यों के लिए [docs/claude-code.md](docs/claude-code.md) देखें। एक Codex एडाप्टर मौजूद है लेकिन अभी तक वास्तविक इंस्टॉल पर इसकी पुष्टि नहीं की गई है।
**GitHub Copilot** ACP के माध्यम से आपके इंस्टॉल किए गए Copilot CLI का उपयोग कर सकता है: `copilot login` के साथ अलग से साइन इन करें।
**Grok Build** ACP (`grok agent stdio`) के माध्यम से आपके इंस्टॉल किए गए `grok` प्रोग्राम का उपयोग कर सकता है: `grok login` के साथ अलग से साइन इन करें।
[docs/grok.md](docs/grok.md) देखें। **Kimi Code CLI** ACP (`kimi acp`) के माध्यम से आपके इंस्टॉल किए गए `kimi` प्रोग्राम का उपयोग कर सकता है:
`kimi login` के साथ अलग से साइन इन करें; इसे अभी तक लाइव नहीं चलाया गया है। अन्य एजेंट जो ACP बोलते हैं (Gemini CLI,
Qwen Code, opencode, goose, Hermes, Maki, Devin) उन्हें प्रति बैकएंड इसमें स्विच किया जा सकता है; उनमें से, Maki
और Devin को लाइव चलाया गया है (Devin बैकएंड की संग्रहीत कुंजी के साथ प्रमाणित करता है — इसका अपना CLI साइन-इन ACP पर मायने नहीं रखता)।
प्रश्नों और विश्लेषण के लिए Anthropic, OpenAI, OpenRouter, xAI (Grok, जब `XAI_API_KEY` सेट हो) और स्थानीय OpenAI-संगत सर्वर उपलब्ध हैं (Settings → AI)।

## एजेंट्स के लिए निर्मित

प्रत्येक टूल एक CLI सबकमांड और एक MCP टूल भी है, इसलिए कोई एजेंट बिना ऐप के किसी लक्ष्य का अध्ययन कर सकता है या पूरा पुनर्निर्माण चला सकता है:

```sh
craft-anything-cli commands                                   # हर टूल, टूलसेट के अनुसार
craft-anything-cli mcp                                        # उन्हें किसी भी MCP क्लाइंट को परोसें
craft-anything-cli rebuild https://example.com "Recreate this website"
```

परिणाम उनके विश्वास, कवरेज और सीमाओं के साथ प्रमाण रिकॉर्ड (evidence records) होते हैं; बड़े परिणाम पहले सारांश के रूप में वापस आते हैं
और `core_evidence_browse` के साथ पेज किए जाते हैं। `craft-anything-cli setup` Craft Anything को कोडिंग-एजेंट ऐप्स से जोड़ता है।

## हुड के नीचे (तकनीकी विवरण)

मूल प्रोग्राम्स, .NET, Java, Android, Apple, Electron/JavaScript, वेबसाइटों, फर्मवेयर, पैकेट कैप्चर, डेटाबेस और गेम फाइलों के लिए
320 टूल (इंजन में 300, बाकी AI और सेटअप परतों से) वाला एक शुद्ध-Rust रिवर्स-इंजीनियरिंग इंजन। इसके अपने डिकोडर, डिसअसेंबलर और डीकंपाइलर
बिना किसी बाहरी प्रोग्राम के काम करते हैं; Deep मोड उन सभी का उपयोग करता है, और इंस्टॉल होने पर Ghidra का भी। यह डेस्कटॉप ऐप (egui),
CLI और MCP सर्वर को शक्ति देता है, और इसके कुछ हिस्से ब्राउज़र में WebAssembly के रूप में चलते हैं। पूरी सूची [docs/tools.md](docs/tools.md) में है।

## शुरुआत करें

इसके लिए Rust **1.97 या नया** आवश्यक है (एक निर्भरता को इसकी आवश्यकता है; `rustup update`)। Debian या Ubuntu पर,
डेस्कटॉप ऐप को इसकी भी आवश्यकता होती है:

```sh
sudo apt-get install build-essential libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libxrandr-dev libxi-dev libgl1-mesa-dev libgtk-3-dev
```

फिर:

```sh
git clone https://github.com/storytold/craft-anything && cd craft-anything
cargo run --release -p craft-anything                # डेस्कटॉप ऐप
cargo install --path apps/craft-anything-cli         # CLI, `craft-anything-cli` के रूप में
craft-anything-cli doctor                            # इंस्टॉल, कोडिंग एजेंट्स और इंजन की जांच करता है
```

निर्माण के लिए आपके कंप्यूटर पर साइन इन किए गए कोडिंग एजेंट की आवश्यकता होती है ([AI](#ai) देखें); `doctor` बताता है कि क्या गायब है।
कमांड लाइन से पुनर्निर्माण करें (टर्मिनल में प्रश्न पूछे जाते हैं):

```sh
craft-anything-cli rebuild https://example.com "Recreate this website"
craft-anything-cli rebuild - "A snake game in Rust" --rounds 1
craft-anything-cli rebuild https://example.com "Make the header blue" --continue-in "<project folder>"
craft-anything-cli rebuild - "Add a contact form" --project-folder "<your folder>" --existing edit
```

नए प्रोजेक्ट `Documents/Craft Anything` में जाते हैं (इसे Settings → General में बदलें)। प्रत्येक प्रोजेक्ट फ़ोल्डर में `craft.json` (अनुरोध, लक्ष्य, स्थिति और इतिहास),
`capture/` (लक्ष्य से क्या रिकॉर्ड किया गया था), `app/` (जेनरेट किया गया प्रोजेक्ट), `checks/` (मूल के साथ प्रत्येक तुलना),
`investigation.cany/` (प्रमाण) और `inbox/` (खुले प्रश्न) होते हैं।

एक प्रोजेक्ट आपके द्वारा चुने गए फ़ोल्डर में भी शुरू हो सकता है (Start के नीचे Choose a folder…, या `--project-folder`)।
यदि इसमें पहले से ही फाइलें हैं, तो आप बताते हैं कि वे क्या हैं: ऐप स्वयं, जिसे बिल्डर उसी स्थान पर संपादित करता है,
या शुरुआत करने के लिए सामग्री, जिसके बगल में `app/` में ऐप बनाया जाता है (Settings → General उत्तर याद रख सकता है)।
Settings → General अधिक फ़ोल्डरों से प्रोजेक्ट भी सूचीबद्ध करता है; किसी एक को हटाने से वह केवल सूची से हटता है।

## स्थिति

> [!IMPORTANT]
> **स्थिति:** Craft Anything प्रारंभिक अल्फा (early alpha) में है। आज क्या काम करता है, क्या आंशिक है और आगे क्या है:
>
> - **आज काम करता है:** डेस्कटॉप ऐप (Simple और Advanced), CLI और MCP सर्वर; बिल्डर के रूप में Claude Code के साथ वेबसाइटों, ऐप्स और गेम्स के लिए Study → Build → Check → Ready वर्कफ़्लो; तीन स्क्रीन चौड़ाइयों पर वेबसाइट जांच; Unity, Unreal या Godot में गेम पुनर्निर्माण; Ghidra के साथ Deep मोड; जेनरेट किए गए चित्र और 3D मॉडल (ऑप्ट-इन, आपकी अपनी fal.ai कुंजी); प्लगइन्स (MCP सर्वर, और `wasm-plugins` विकल्प के साथ बिल्ड में WASM घटक)।
> - **आंशिक रूप से तैयार:** API कुंजियों और अन्य कोडिंग एजेंट्स के साथ निर्माण (निर्मित, अभी तक लाइव नहीं चलाया गया), ऐप्स और गेम्स के लिए व्यवहार जांच, कुछ इंजन टूल जिनका परीक्षण केवल स्टैंड-इन के विरुद्ध किया गया है।
> - **रिलीज़ किया गया:** Windows, macOS, Linux और FreeBSD के लिए इंस्टॉलर के साथ सार्वजनिक रिलीज़ [Releases पृष्ठ](https://github.com/storytold/craft-anything/releases) पर प्रकाशित हैं; वे अभी भी अल्फा हैं।
>
> [docs/STATUS.md](docs/STATUS.md) में विवरण है और प्रत्येक भाग की जांच कैसे की गई,
> [docs/tool-status.md](docs/tool-status.md) में टूल-दर-टूल चेकलिस्ट है, और
> [docs/ROADMAP.md](docs/ROADMAP.md) में आइटम दर आइटम योजना है। कृपया समस्याएं दर्ज करें, या हमें [Discord](https://discord.gg/artcraft) पर बताएं कि क्या टूट गया है।

**जिम्मेदार उपयोग।** Craft Anything का उपयोग उन सॉफ़्टवेयर पर करें जिनका आप स्वामित्व रखते हैं या जिनकी जांच करने की आपको अनुमति है। यह कभी भी DRM, लॉगिन या एंटी-चीट को बायपास नहीं करता है। पुनर्निर्माण प्रमाणों से लेआउट, शैली और व्यवहार को फिर से बनाते हैं; एजेंट को कहा जाता है कि वह लोगो, फ़ोटो या टेक्स्ट की नकल न करे जब तक कि आप पुष्टि न करें कि आप उनके मालिक हैं या आपके पास अनुमति है।

**निर्भरताएं (dependencies) इंस्टॉल करने से कोड चलता है।** जब कोई बिल्डर किसी प्रोजेक्ट की निर्भरताएं इंस्टॉल करता है, तो कमांड आपके कंप्यूटर पर चलते हैं, और पैकेज इंस्टॉल होते समय कोड चला सकते हैं। npm डिफ़ॉल्ट रूप से प्रत्येक पैकेज की इंस्टॉल स्क्रिप्ट चलाता है, और Rust बिल्ड स्क्रिप्ट और Python सोर्स पैकेज अपना स्वयं का सेटअप कोड चलाते हैं। Craft Anything उस तरह के कमांड से पहले पूछता है जिसे उसने इस प्रोजेक्ट में नहीं देखा है (`npm`, `cargo`…)। `npm` के लिए "always allow" चुनने से बाद के हर npm कमांड को बिना पूछे चलने दिया जाता है, इसलिए ऐसा केवल उसी प्रोजेक्ट के लिए करें जिसकी निर्भरताओं पर आपको भरोसा हो। बिना उनकी इंस्टॉल स्क्रिप्ट के npm पैकेज इंस्टॉल करने के लिए, `npm install --ignore-scripts` चलाएं।

## डाउनलोड

GitHub पर, [नवीनतम रिलीज़ (latest release)](https://github.com/storytold/craft-anything/releases/latest) में नीचे सूचीबद्ध हर बिल्ड है, और [सभी रिलीज़ (all releases)](https://github.com/storytold/craft-anything/releases) में पहले के संस्करण और उनके नोट्स हैं। फ़ाइल नामों में `<ver>` संस्करण संख्या है, और `SHA256SUMS.txt` प्रत्येक फ़ाइल के लिए एक चेकसम सूचीबद्ध करता है।

### Windows

| बिल्ड | इंस्टॉलर | पोर्टेबल |
|---|---|---|
| x64 (64-बिट Intel/AMD) | `craft-anything-<ver>-windows-x64.msi` | `craft-anything-<ver>-windows-x64-portable.zip` |
| arm64 (Snapdragon और अन्य ARM PC) | `craft-anything-<ver>-windows-arm64.msi` | `craft-anything-<ver>-windows-arm64-portable.zip` |

इंस्टॉलर और निष्पादन योग्य (executables) कोड-साइन किए गए हैं। पोर्टेबल ज़िप अपनी सेटिंग्स ऐप के बगल में रखता है।

### macOS

| बिल्ड | फ़ाइल | नोट्स |
|---|---|---|
| ऐप, यूनिवर्सल (Apple silicon + Intel) | `craft-anything-<ver>-macos-universal.dmg` | हस्ताक्षरित और नोटराइज़्ड |
| कमांड-लाइन टूल, यूनिवर्सल | `craft-anything-cli-<ver>-macos-universal.zip` | हस्ताक्षरित और नोटराइज़्ड; यदि macOS इसे ब्लॉक करता है तो नीचे देखें |

0.2.0 के बाद के संस्करणों में ऐप में ही कमांड-लाइन टूल शामिल है, इसलिए बिल्ड को अलग ज़िप की आवश्यकता नहीं है। आपको इसकी आवश्यकता केवल ऐप के बिना कमांड लाइन का उपयोग करने के लिए है।

ज़िप के ब्राउज़र डाउनलोड को "Apple could not verify craft-anything-cli" के साथ रोका जा सकता है (एक अकेला प्रोग्राम अपने साथ अपना नोटराइज़ेशन नहीं ले जा सकता, इसलिए macOS को इसे ऑनलाइन देखना पड़ता है)। टर्मिनल से डाउनलोड की इस तरह जांच नहीं की जाती है, इसलिए इसके बजाय इसका उपयोग करें:

```sh
ver=0.2.0   # इसे अपने इच्छित संस्करण में बदलें
curl -fLO "https://github.com/storytold/craft-anything/releases/download/v$ver/craft-anything-cli-$ver-macos-universal.zip"
ditto -x -k "craft-anything-cli-$ver-macos-universal.zip" .
mkdir -p ~/.local/bin
mv "craft-anything-cli-$ver-macos-universal/craft-anything-cli" ~/.local/bin/
~/.local/bin/craft-anything-cli --version
```

इसे केवल `craft-anything-cli` के रूप में चलाने के लिए, अपने `PATH` में `~/.local/bin` जोड़ें।

यदि आपके पास पहले से ही ब्लॉक की गई कॉपी है, तो Done दबाएं (Move to Bin नहीं), फिर `xattr -d com.apple.quarantine <path to craft-anything-cli>` चलाएं, या System Settings → Privacy & Security → Open Anyway में इसकी अनुमति दें।

#### यह जांचना कि Mac डाउनलोड हस्ताक्षरित और नोटराइज़्ड है

प्रत्येक Mac रिलीज़ Developer ID प्रमाणपत्र के साथ हस्ताक्षरित है और Apple द्वारा नोटराइज़्ड है। डाउनलोड की स्वयं जांच करने के लिए, टर्मिनल में इन्हें चलाएं (`<ver>` को संस्करण से और पथों को अपने पथों से बदलें):

```sh
# डिस्क इमेज: "accepted" और "source=Notarized Developer ID" का मतलब है कि यह पास हो गया
spctl --assess --type open --context context:primary-signature -v "craft-anything-<ver>-macos-universal.dmg"
# नोटराइज़ेशन टिकट संलग्न है: "The validate action worked!" प्रिंट करता है
xcrun stapler validate "craft-anything-<ver>-macos-universal.dmg"

# डिस्क इमेज खोलने के बाद ऐप: हस्ताक्षर सत्यापित होना चाहिए
codesign --verify --deep --strict --verbose=2 "/Volumes/<disk image name>/Craft Anything.app"
spctl --assess --type execute --verbose "/Volumes/<disk image name>/Craft Anything.app"

# कमांड-लाइन टूल: एक अकेला प्रोग्राम टिकट नहीं ले जा सकता, इसलिए macOS इसे ऑनलाइन जांचता है
codesign --verify --strict --verbose=2 ~/.local/bin/craft-anything-cli
codesign -dv --verbose=4 ~/.local/bin/craft-anything-cli 2>&1 | grep Authority
```

`Authority` पंक्तियों में "Developer ID Application" प्रमाणपत्र का नाम होना चाहिए। यदि कोई जांच विफल हो जाती है, तो फ़ाइल न चलाएं; आउटपुट और रिलीज़ टैग के साथ इसकी रिपोर्ट करें।

### Linux

| प्रारूप | x86_64 | aarch64 (ARM64) | नोट्स |
|---|---|---|---|
| AppImage | `craft-anything-<ver>-linux-x86_64.AppImage` | `craft-anything-<ver>-linux-aarch64.AppImage` | कहीं भी चलता है; [AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate) (`.zsync` फ़ाइलें) के साथ खुद को अपडेट करता है |
| Flatpak | `craft-anything-<ver>-linux-x86_64.flatpak` | `craft-anything-<ver>-linux-aarch64.flatpak` | सैंडबॉक्स किया गया है, इसलिए यह आपके कंप्यूटर पर ब्राउज़र शुरू नहीं कर सकता है, जिसकी वेबसाइटों के अध्ययन के लिए आवश्यकता होती है, या आपके कंप्यूटर के कंपाइलर और टूलचेन (Rust, एक C कंपाइलर, Unity या Unreal) का उपयोग नहीं कर सकता है, जिसकी निर्माण के लिए आवश्यकता होती है: उनके लिए किसी अन्य पैकेज का उपयोग करें; `flatpak install --user <file>` |
| Debian/Ubuntu | `craft-anything-<ver>-linux-x86_64.deb` | `craft-anything-<ver>-linux-aarch64.deb` | |
| Fedora/RHEL/openSUSE | `craft-anything-<ver>-linux-x86_64.rpm` | `craft-anything-<ver>-linux-aarch64.rpm` | |
| Tarball | `craft-anything-<ver>-linux-x86_64.tar.gz` | `craft-anything-<ver>-linux-aarch64.tar.gz` | कहीं भी अनपैक करें |

RISC-V (riscv64) बिल्ड `craft-anything-<ver>-linux-riscv64.tar.gz`, `craft-anything-<ver>-linux-riscv64.deb`, और `craft-anything-<ver>-linux-riscv64.rpm` के रूप में उपलब्ध हैं।

AppImage में CLI भी होता है: `<AppImage> --cli <command>` चलाएं (उदाहरण के लिए MCP क्लाइंट के लिए `<AppImage> --cli mcp`), या AppImage के लिए `craft-anything-cli` नाम से एक लिंक बनाएं और उसे चलाएं।

### FreeBSD

वर्तमान न्यूनतम समर्थित FreeBSD संस्करण 15.1 है। वर्तमान पूर्व-निर्मित अभिलेखागार (prebuilt archives) FreeBSD 15.1-STABLE के विरुद्ध बनाए गए हैं; पुराने FreeBSD संस्करण समर्थित नहीं हैं।

| बिल्ड | फ़ाइल |
|---|---|
| x86_64 | `craft-anything-<ver>-freebsd-x86_64.tar.gz` |
| aarch64 (ARM64) | `craft-anything-<ver>-freebsd-aarch64.tar.gz` |

### Web (WebAssembly)

| बिल्ड | फ़ाइल | नोट्स |
|---|---|---|
| ब्राउज़र व्यूअर | `craft-anything-web-<ver>.zip` | ब्राउज़र में बताता है कि फ़ाइल क्या है (फ़ाइल कभी भी इसे छोड़ती नहीं है); फ़ोल्डर को किसी भी स्टैटिक वेब सर्वर पर होस्ट करें ([packaging/web/README.md](packaging/web/README.md)) |

<br>

<p align="center">
  <a href="https://discord.gg/artcraft"><img alt="Discord पर ArtCraft समुदाय से जुड़ें" src="https://img.shields.io/badge/Join%20us%20on%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" height="40"></a>
</p>

<h3 align="center">आइए हमारे साथ मिलकर चीज़ें बनाएं</h3>

<p align="center">
  हमारा Discord वह जगह है जहाँ हर तरह के कलाकार इकट्ठा होते हैं: वे लोग जो पेंट करते हैं, शूट करते हैं, चित्र बनाते हैं, फिल्म काटते हैं,
  टाइप सेट करते हैं, और वे लोग जो अभी भी यह पता लगा रहे हैं कि उन्हें क्या बनाना पसंद है। आप जिस पर काम कर रहे हैं उसे साझा करें,
  मदद मांगें, हमें बताएं कि क्या टूट गया है, या हमें बताएं कि आप क्या चाहते हैं कि ये टूल कर सकें।
  आपका माध्यम चाहे जो भी हो और आप इसे कितने भी समय से कर रहे हों, यहाँ आपका स्वागत है।
</p>

<p align="center">
  <a href="https://discord.gg/artcraft"><b>discord.gg/artcraft</b></a> ·
  <a href="https://getartcraft.com/">getartcraft.com</a> ·
  <a href="https://getartcraft.com/apps">क्राफ्टिंग ऐप्स</a> ·
  <a href="https://github.com/storytold/craft-anything">Craft Anything</a>
</p>

---

## क्राफ्ट ऐप सूट (The Craft App Suite)

| | ऐप | यह किस लिए है | कोड | और जानें |
|:-:|---|---|---|---|
| <img src="https://raw.githubusercontent.com/storytold/photocraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.photocraft.png" alt="" width="32" height="32"> | **PhotoCraft** | इमेज एडिटिंग: लेयर्स, मास्क, टाइप और वास्तविक PSD फाइलें | [GitHub](https://github.com/storytold/photocraft) | [वेबसाइट](https://getartcraft.com/apps/photocraft) |
| <img src="https://raw.githubusercontent.com/storytold/vectorcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.vectorcraft.png" alt="" width="32" height="32"> | **VectorCraft** | वेक्टर इलस्ट्रेशन | [GitHub](https://github.com/storytold/vectorcraft) | [वेबसाइट](https://getartcraft.com/apps/vectorcraft) |
| <img src="https://raw.githubusercontent.com/storytold/filmcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.filmcraft.png" alt="" width="32" height="32"> | **FilmCraft** | वीडियो एडिटिंग, रंग और ध्वनि | [GitHub](https://github.com/storytold/filmcraft) | [वेबसाइट](https://getartcraft.com/apps/filmcraft) |
| <img src="https://raw.githubusercontent.com/storytold/lightcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.lightcraft.png" alt="" width="32" height="32"> | **LightCraft** | फोटो लाइब्रेरी और रॉ (raw) डेवलपमेंट | [GitHub](https://github.com/storytold/lightcraft) | [वेबसाइट](https://getartcraft.com/apps/lightcraft) |
| <img src="https://raw.githubusercontent.com/storytold/pdfcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.pdfcraft.png" alt="" width="32" height="32"> | **PdfCraft** | PDF पढ़ना, व्यवस्थित करना और सुरक्षित करना | [GitHub](https://github.com/storytold/pdfcraft) | [वेबसाइट](https://getartcraft.com/apps/pdfcraft) |
| <img src="https://raw.githubusercontent.com/storytold/effectcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.effectcraft.png" alt="" width="32" height="32"> | **EffectCraft** | मोशन ग्राफिक्स और विजुअल इफेक्ट्स | [GitHub](https://github.com/storytold/effectcraft) | [वेबसाइट](https://getartcraft.com/apps/effectcraft) |
| <img src="https://raw.githubusercontent.com/storytold/designcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.designcraft.png" alt="" width="32" height="32"> | **DesignCraft** | पेज लेआउट और प्रकाशन | [GitHub](https://github.com/storytold/designcraft) | [वेबसाइट](https://getartcraft.com/apps/designcraft) |
| <img src="https://raw.githubusercontent.com/storytold/figcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.figcraft.png" alt="" width="32" height="32"> | **FigCraft** | इंटरफ़ेस डिज़ाइन और प्रोटोटाइपिंग | [GitHub](https://github.com/storytold/figcraft) | [वेबसाइट](https://getartcraft.com/apps/figcraft) |
| <img src="https://raw.githubusercontent.com/storytold/wordcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.wordcraft.png" alt="" width="32" height="32"> | **WordCraft** | वर्ड प्रोसेसिंग और दस्तावेज़ | [GitHub](https://github.com/storytold/wordcraft) | [वेबसाइट](https://getartcraft.com/apps/wordcraft) |
| <img src="https://raw.githubusercontent.com/storytold/soundcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.soundcraft.png" alt="" width="32" height="32"> | **SoundCraft** | ऑडियो रिकॉर्डिंग और एडिटिंग | [GitHub](https://github.com/storytold/soundcraft) | [वेबसाइट](https://getartcraft.com/apps/soundcraft) |
| <img src="https://raw.githubusercontent.com/storytold/deckcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.deckcraft.png" alt="" width="32" height="32"> | **DeckCraft** | प्रेजेंटेशन और स्लाइड डेक | [GitHub](https://github.com/storytold/deckcraft) | [वेबसाइट](https://getartcraft.com/apps/deckcraft) |
| <img src="https://raw.githubusercontent.com/storytold/cadcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.cadcraft.png" alt="" width="32" height="32"> | **CADCraft** | कंप्यूटर-एडेड डिज़ाइन | [GitHub](https://github.com/storytold/cadcraft) | [वेबसाइट](https://getartcraft.com/apps/cadcraft) |
| <img src="https://raw.githubusercontent.com/storytold/gridcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.gridcraft.png" alt="" width="32" height="32"> | **GridCraft** | स्प्रेडशीट और डेटा | [GitHub](https://github.com/storytold/gridcraft) | [वेबसाइट](https://getartcraft.com/apps/gridcraft) |
| <img src="https://raw.githubusercontent.com/storytold/texturecraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.texturecraft.png" alt="" width="32" height="32"> | **TextureCraft** | 3D टेक्सचर पेंटिंग | [GitHub](https://github.com/storytold/texturecraft) | [वेबसाइट](https://getartcraft.com/apps/texturecraft) |
| <img src="https://raw.githubusercontent.com/storytold/materialcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.materialcraft.png" alt="" width="32" height="32"> | **MaterialCraft** | नोड-आधारित प्रक्रियात्मक सामग्री | [GitHub](https://github.com/storytold/materialcraft) | [वेबसाइट](https://getartcraft.com/apps/materialcraft) |
| <img src="https://raw.githubusercontent.com/storytold/craft-anything/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.craft-anything.png" alt="" width="32" height="32"> | **Craft Anything** | देखें कि कोई भी सॉफ़्टवेयर कैसे काम करता है, फिर अपना खुद का बनाएं | [GitHub](https://github.com/storytold/craft-anything) | [वेबसाइट](https://getartcraft.com/apps/craft-anything) |
| <img src="https://raw.githubusercontent.com/tangency-labs/solidcraft/main/assets/icons/app/linux/exports/hicolor/64x64/apps/io.tangencylabs.solidcraft.png" alt="" width="32" height="32"> | **SolidCraft** | Tangency Labs द्वारा पैरामीट्रिक 3D CAD (सामुदायिक ऐप) | [GitHub](https://github.com/tangency-labs/solidcraft) | |


## लाइसेंस और श्रेय

Craft Anything आपके विकल्प पर [MIT](LICENSE-MIT) या [Apache-2.0](LICENSE-APACHE) के तहत दोहरे-लाइसेंस (dual-licensed) प्राप्त है।
कॉपीराइट (c) 2026 ArtCraft टीम और Craft Anything योगदानकर्ता ([CONTRIBUTORS.md](CONTRIBUTORS.md))। आवश्यक सूचनाएं [NOTICE](NOTICE) में हैं।

बंडल किए गए फ़ॉन्ट, आइकन, चित्र और अन्य संपत्तियां अपने स्वयं के खुले लाइसेंस रखती हैं; प्रत्येक को [ATTRIBUTION.md](ATTRIBUTION.md) में इसके लेखक, स्रोत और लाइसेंस के साथ सूचीबद्ध किया गया है।

स्क्रीनशॉट उनके लिए बनाए गए नमूना प्रोजेक्ट दिखाते हैं: example.com, एक स्नेक गेम और एक छोटा कैलकुलेटर प्रोग्राम।

[`docs/brand/`](docs/brand/) में ArtCraft नाम, वर्डमार्क और लोगो ArtCraft टीम के ट्रेडमार्क हैं और इस लाइसेंस के अंतर्गत नहीं आते हैं। उनका उपयोग केवल अपरिवर्तित रूप में, और केवल इस रिपॉजिटरी और Craft Anything के हिस्से के रूप में, [`docs/brand/LICENSE-brand.txt`](docs/brand/LICENSE-brand.txt) के तहत किया जा सकता है। फोर्क्स और संशोधित संस्करणों को उन्हें हटाना होगा।

<p align="center">
  <a href="https://getartcraft.com/"><img alt="ArtCraft" src="docs/brand/artcraft-mark.svg" width="28"></a><br>
  <sub><a href="https://getartcraft.com/">ArtCraft</a> टीम और समुदाय द्वारा निर्मित।</sub>
</p>
