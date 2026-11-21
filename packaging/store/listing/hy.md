# Wakeshot Store listing: Armenian (hy-am)

What Haik pastes into Partner Center for this listing language, field by field, for the first submission. Haik reviews
this file before it is pasted. A full translation of `en.md`, written to read naturally, not word for word. The app
itself is in English, so its menu words (Keep awake, Automatic, Quit and so on) and the Windows setting names stay in
English, and the description says the interface is English (Store Policies 10.7). Worth a close look: the article before
a vowel (Wakeshot-ն, համակարգիչն), the words chosen for tray (առաջադրանքների վահանակ), hold (պահում) and log (մատյան).

Field names and limits are Learn's ("Add and edit Store listing info for MSIX app", "Add additional information for MSIX
app", "App screenshots, images, and trailers for MSIX app", read 2026-11-21). The lengths at the end were counted by
script on 2026-11-21, in characters; recount a field after editing it. Copy what is inside each box, without the box.

Partner Center: the package declares only `en-us`, so add this language under Store listings > **Add/remove languages**
> **Manage additional languages** (Learn: "You can also create Store listings in additional languages which aren't
supported by your packages").

If the Store build ships without `wakeshot run`, delete feature 6 and the "Any command" line of the description before
pasting.

## Product name

```text
Wakeshot
```

## Description

Plain text: Learn asks for no HTML, code or URLs here; the links have their own fields.

```text
Wakeshot-ն արթուն է պահում ձեր Windows համակարգիչը, քանի դեռ այն ինչ-որ բանի համար պետք է, իսկ հետո թողնում է, որ քնի սովորականի պես։

ԱԲ գործակալի աշխատանք, երկար build կամ ցանկացած այլ հրաման, կամ Keep awake՝ Wakeshot-ի ընտրացանկից։ Քանի դեռ դրանցից որևէ մեկն ընթանում է, համակարգիչը չի քնում, նույնիսկ եթե նոութբուքի կափարիչը փակ է։ Երբ աշխատանքն ավարտվում է, վերադառնում են ձեր սեփական սնուցման կարգավորումները։ Փոքր հավելված առաջադրանքների վահանակի անկյունում. ոչ մի պատուհան, որ պետք լինի սովորել, և ուրիշ ոչինչ տեղադրելու կարիք չկա։

Հավելվածի ինտերֆեյսն անգլերեն է։

Ինչն է համակարգիչն արթուն պահում
- ԱԲ գործակալներ՝ Claude Code, Codex CLI, Copilot CLI, Copilot in VS Code և OpenCode։ Համակարգիչն արթուն է մնում, քանի դեռ գործակալն աշխատում է ձեր առաջադրանքի վրա կամ կատարում է ֆոնային աշխատանք, որն ինքն է սկսել։ Յուրաքանչյուրը փորձարկվել է իրական աշխատանքում։ Wakeshot-ը կարդում է միայն այն փոքր ֆայլերը, որոնք պահում է գործակալը, և երբեք չի փոխում նրա կարգավորումները։
- Ցանկացած հրաման՝ build-ը, թեստերը կամ պահուստային պատճենումը սկսեք wakeshot run հրամանով, և համակարգիչը չի քնի, մինչև հրամանն ավարտվի։ Հրամանը պահպանում է իր ելքի կոդը։
- Ցանկացած սկրիպտ՝ փոքր hold ֆայլը համակարգիչն արթուն է պահում, քանի դեռ աշխատում է դրանում նշված պրոցեսը։
- Դուք ինքներդ՝ ընտրացանկի Keep awake կետը՝ 30 րոպեով, 1, 2 կամ 4 ժամով կամ մինչև անջատեք, իսկ Keep screen on-ը՝ եթե էկրանն էլ պետք է միացված մնա։

Ընտրացանկի Automatic անջատիչը, որը լռելյայն միացված է, կառավարում է գործակալները, հրամանները և hold ֆայլերը։ Keep awake-ն աշխատում է ամեն դեպքում։

Մեկ գիշեր Wakeshot-ի հետ
1. Դուք ԱԲ գործակալին երկար առաջադրանք եք տալիս ու հեռանում։ Պատկերակի լույսը վառվում է։ Էկրանը մարում է իր սովորական ժամանակին. սպասում է միայն քունը։
2. Դուք փակում եք կափարիչը։ Կարճ ազդանշանը հայտնում է, որ նոութբուքը շարունակում է աշխատել, և Wakeshot-ը կողպում է այն, այնպես որ փակ նոութբուքը երբեք չի աշխատում ապակողպված վիճակում։
3. Աշխատանքն ավարտվում է գիշերը։ Wakeshot-ն անմիջապես վերադարձնում է կափարիչի և քնի ձեր կարգավորումները։ Ստեղնաշարի և մկնիկի 5 րոպե անգործությունից հետո հնչում է մեղմ ձայն, և Wakeshot-ը քնեցնում է նոութբուքը։
4. Առավոտ։ Բացում եք կափարիչը և մուտք գործում համակարգ։ Ծանուցումն ասում է, թե որքան ժամանակ է համակարգիչն աշխատել փակ կափարիչով, և ինչն էր այն արթուն պահում։
5. Իսկ եթե մարտկոցն ավելի շուտ նստե՞ց։ Երբ լիցքն իջնում է Windows-ի էներգախնայողության շեմից ցածր, Wakeshot-ը մի կողմ է քաշվում և վերադարձնում ձեր կարգավորումները։

Ինչ է փոխում ձեր համակարգչում
Երբ համակարգիչը պահող ոչինչ չկա, Wakeshot-ը չի փոխում ոչինչ։ Երբ ինչ-որ բան պահում է, այն Windows-ից խնդրում է չքնեցնել համակարգը և փոխում է ձեր ակտիվ սնուցման սխեմայի երեք կարգավորում՝ կափարիչը փակելիս գործողությունը դարձնում է «Do nothing» (ոչինչ չանել)՝ թե՛ ցանցից, թե՛ մարտկոցից աշխատելիս, իսկ մարտկոցով քնի ժամանակը՝ «Never» (երբեք)։ Ձեր արժեքները վերադառնում են, երբ աշխատանքն ավարտվում է, Quit-ի ժամանակ, համակարգից դուրս գալիս, հաջորդ գործարկման ժամանակ և ապատեղադրելիս։ Եթե պահման ընթացքում դրանցից մեկն ինքներդ փոխեք, անմիջապես կհաղթի ձեր փոփոխությունը։ Ընտրացանկի Restore my power settings կետն ամեն ինչ անմիջապես վերադարձնում է։ Wakeshot-ին ադմինիստրատորի իրավունքներ պետք չեն, և այն չի դիպչում այլ հավելվածներին։

Գաղտնիություն
Առանց հաշիվ ստեղծելու, առանց տելեմետրիայի և առանց ցանցային հարցումների։ Թարմացումները գալիս են Microsoft Store-ից և սպասում են Wakeshot-ի հաջորդ գործարկմանը։ Մատյանը մնում է ձեր համակարգչում և երբեք չի պահում գործակալներին ուղղված ձեր հարցումները կամ զրույցի տեքստը։

Սահմանափակումներ
Դեռ չեն աջակցվում Cursor-ը, Antigravity-ն և VS Code-ի սեփական Local զրույցները։ Դրանցից յուրաքանչյուրը կարող է կանգ առնել՝ առանց նշան թողնելու, որ աշխատանքն ավարտվել է, իսկ Wakeshot-ը ժամաչափով երբեք չի գուշակում։ Եթե պահման ընթացքում Windows-ը վթարի ենթարկվի կամ հոսանքն անջատվի, ձեր կարգավորումները կվերադառնան Wakeshot-ի հաջորդ գործարկման ժամանակ։

Ինչպես սկսել
Տեղադրելուց հետո մեկ անգամ բացեք Wakeshot-ը Start ընտրացանկից։ Դրանից հետո այն ինքն է գործարկվելու ամեն անգամ, երբ մուտք գործեք համակարգ։ Պատկերակը կարող է թաքնված լինել առաջադրանքների վահանակի ^ սլաքի տակ. առաջին ծանուցումը կասի, թե ինչպես այն միշտ տեսանելի պահել։

Պահանջներ
Windows 11, 24H2 կամ ավելի նոր տարբերակ, x64 կամ ARM64։ Անվճար է և բաց կոդով (MIT)։
```

## What's new in this version

Leave it blank for the first submission (Learn: "If this is the first time you're submitting your app, leave this field
blank"). Kept for the first update, or if Partner Center asks:

```text
Առաջին տարբերակը Microsoft Store-ում։ Նույն Wakeshot-ն է, ինչ GitHub-ում, միայն թե այն թարմացնում է Store-ը։ Թարմացումը սպասում է Wakeshot-ի հաջորդ գործարկմանը։
```

## Product features

One feature per box line, each into its own field (no bullets: the Store adds them).

```text
Համակարգիչն արթուն է մնում, քանի դեռ ԱԲ գործակալն աշխատում է ձեր առաջադրանքի վրա՝ Claude Code, Codex CLI, Copilot CLI, Copilot in VS Code կամ OpenCode
Երբ աշխատանքն ավարտվում է, համակարգիչը քնում է սովորականի պես, և վերադառնում են ձեր սնուցման կարգավորումները
Նոութբուքը շարունակում է աշխատել փակ կափարիչով, քանի դեռ ինչ-որ բան այն պահում է, և կողպվում է
Keep awake ընտրացանկից՝ 30 րոպե, 1, 2 կամ 4 ժամ կամ մինչև անջատեք
Keep screen on, երբ էկրանն էլ պետք է միացված մնա
wakeshot run հրամանը համակարգիչն արթուն է պահում, մինչև ցանկացած հրաման ավարտվի՝ build, թեստեր, պահուստային պատճենում
Hold ֆայլերով ցանկացած սկրիպտ կարող է համակարգիչն արթուն պահել, քանի դեռ աշխատում է իր պրոցեսը
Պատկերակը ցույց է տալիս վիճակը, իսկ հուշումը՝ թե ինչն է համակարգիչն արթուն պահում
Սնուցման կարգավորումները փոխվում են միայն պահման ընթացքում, հետո վերադառնում են ձեր արժեքները
Կարգավորման ձեր սեփական փոփոխությունն անմիջապես հաղթում է
Աշխատանքն ավարտվելուց հետո քնեցնում է փակ նոութբուքը
Մի կողմ է քաշվում, երբ մարտկոցի լիցքն իջնում է Windows-ի էներգախնայողության շեմից ցածր
Առավոտյան ծանուցումն ասում է, թե որքան է համակարգիչն աշխատել փակ կափարիչով, և ինչն էր այն արթուն պահում
Ընտրացանկը հետևում է առաջադրանքների վահանակի բաց կամ մուգ ռեժիմին
Առանց ադմինիստրատորի իրավունքների, առանց հաշիվ ստեղծելու, առանց տելեմետրիայի
Անվճար և բաց կոդով (MIT)
```

## Screenshots

Upload from `packaging/store/screenshots/` in this order, each with its caption. Every language needs its own upload of
the same files (Learn).

| # | File | Caption |
|---|---|---|
| 1 | `1-tooltip-and-menu-light.png` | Երբ երկու գործակալ է աշխատում, հուշումը երկուսի անունն էլ տալիս է։ Սեղմեք պատկերակին՝ ընտրացանկը բացելու համար։ |
| 2 | `2-keep-awake-dark.png` | Keep awake ընտրացանկից՝ 30 րոպե, 1, 2 կամ 4 ժամ կամ մինչև անջատեք։ |
| 3 | `3-not-holding-then-holding-light.png` | Քանի դեռ ինչ-որ բան համակարգիչն արթուն է պահում, պատկերակի լույսը վառ է։ |
| 4 | `4-tooltip-and-menu-dark.png` | Նույնը մուգ ռեժիմում. հուշումն ասում է, թե ինչն է համակարգիչն արթուն պահում, իսկ ընտրացանկում բոլոր կառավարումներն են։ |
| 5 | `5-not-holding-then-holding-dark.png` | Ոչինչ չի պահում՝ համակարգիչը քնում է սովորականի պես։ Ինչ-որ բան պահում է՝ արթուն է մնում։ |

The captions as plain text, one per line:

```text
Երբ երկու գործակալ է աշխատում, հուշումը երկուսի անունն էլ տալիս է։ Սեղմեք պատկերակին՝ ընտրացանկը բացելու համար։
Keep awake ընտրացանկից՝ 30 րոպե, 1, 2 կամ 4 ժամ կամ մինչև անջատեք։
Քանի դեռ ինչ-որ բան համակարգիչն արթուն է պահում, պատկերակի լույսը վառ է։
Նույնը մուգ ռեժիմում. հուշումն ասում է, թե ինչն է համակարգիչն արթուն պահում, իսկ ընտրացանկում բոլոր կառավարումներն են։
Ոչինչ չի պահում՝ համակարգիչը քնում է սովորականի պես։ Ինչ-որ բան պահում է՝ արթուն է մնում։
```

## Store logos and trailer

Logos come from `packaging/store/images/`. Trailer: leave it out of the first submission; why and what to upload later
are in `packaging/store/certification.md`, "The trailer". Its title, when it goes in:

```text
Wakeshot-ը 38 վայրկյանում
```

## Short description

Under "Supplemental fields". Learn: best under 270 characters.

```text
Ձեր համակարգիչն արթուն է մնում, քանի դեռ ձեր ԱԲ գործակալն աշխատում է։ Հետո այն քնում է սովորականի պես, և վերադառնում են ձեր սնուցման կարգավորումները։ Ձեռքով արթուն պահելը նույն ընտրացանկում է, այնպես որ երկրորդ ծրագիր պետք չի լինի։
```

## Additional system requirements: Minimum hardware

One item per line, each into its own field. The Store also shows the Windows version from the package (`MinVersion`
10.0.26100.0).

```text
Windows 11, 24H2 (build 26100) կամ ավելի նոր տարբերակ
x64 կամ ARM64 պրոցեսոր
Կափարիչի հետ կապված գործառույթների համար պետք է նոութբուք
```

Recommended hardware: leave empty.

## Keywords

Up to 7, each up to 40 characters, at most 21 words in all (Learn). Store Policies 10.1.3: relevant, no pricing words,
no other product's name, so no agent names here.

```text
արթուն պահել
կանխել քունը
չքնել
փակ կափարիչ
ԱԲ գործակալ
կոդի գործակալ
keep awake
```

## Copyright and trademark info

```text
Copyright (c) 2026 Haik Asatryan. Ապրանքների անուններն իրենց սեփականատերերի ապրանքանիշերն են. Wakeshot-ը նրանց հետ կապված չէ։
```

## Additional license terms, Developed by

Leave both blank. Blank license terms mean the Store's Standard Application License Terms; the MIT license covers the
source on GitHub. Published by already shows Haik Asatryan.

## Properties (one set for all languages)

| Field | Value |
|---|---|
| Privacy policy URL | `https://haikasatryan.github.io/wakeshot/privacy.html` |
| Website | `https://haikasatryan.github.io/wakeshot/` |
| Support contact info | `https://github.com/HaikAsatryan/wakeshot/issues` |
| Category | Utilities + tools (Learn's name; the form may write it Utilities & tools), no subcategory |
| Secondary category | Developer tools (optional: it is where people look for tools that work beside builds and coding agents) |

## Lengths

Keywords: 7 of 7, 13 words of 21.

| Field | Limit | Length |
|---|---|---|
| Product name | picked from the reserved name | 8 |
| Description | 10000 | 4230 |
| What's new in this version | 1500 | 160 |
| Product feature 1 | 200 | 150 |
| Product feature 2 | 200 | 108 |
| Product feature 3 | 200 | 94 |
| Product feature 4 | 200 | 65 |
| Product feature 5 | 200 | 48 |
| Product feature 6 | 200 | 117 |
| Product feature 7 | 200 | 94 |
| Product feature 8 | 200 | 81 |
| Product feature 9 | 200 | 93 |
| Product feature 10 | 200 | 57 |
| Product feature 11 | 200 | 52 |
| Product feature 12 | 200 | 86 |
| Product feature 13 | 200 | 103 |
| Product feature 14 | 200 | 65 |
| Product feature 15 | 200 | 76 |
| Product feature 16 | 200 | 24 |
| Screenshot caption 1 | 200 | 111 |
| Screenshot caption 2 | 200 | 66 |
| Screenshot caption 3 | 200 | 72 |
| Screenshot caption 4 | 200 | 118 |
| Screenshot caption 5 | 200 | 89 |
| Trailer title | 255 | 25 |
| Short description | 1000 | 231 |
| Minimum hardware item 1 | 200 | 53 |
| Minimum hardware item 2 | 200 | 22 |
| Minimum hardware item 3 | 200 | 57 |
| Keyword 1 | 40 | 12 |
| Keyword 2 | 40 | 12 |
| Keyword 3 | 40 | 5 |
| Keyword 4 | 40 | 11 |
| Keyword 5 | 40 | 11 |
| Keyword 6 | 40 | 13 |
| Keyword 7 | 40 | 10 |
| Copyright and trademark info | 200 | 125 |

Short description: Learn shows the first 270 characters in some views.
