# Darkshade's art

These files are Darkshade's, from his Kid Icarus: Uprising v355 PC-recomp
handoff (`KIU-v350-PC-Recomp-Handoff-All-Languages/assets/menu-art/`). They are
used with his permission, on one condition: **the art is never modified**. Do
not repaint, recolour, crop, resize, re-encode or re-save these files. They
are his files byte for byte; `darkshade.rs` checks the hashes below in a test.

## More Controls

`more-controls/<Language>.png` is his `<Language>/More Controls - EDIT.png`,
renamed only. Each sheet is 256 by 704: 22 Rows of 32, each a whole Row (icon,
title and the On/Off buttons), white with the art in its alpha, in his
More Controls order (`reference/settings.json` `main_order`). The four native
Rows (Guide Arrow, Shot Homing, Aim Assist, Autofire) and the On/Off buttons
reproduce the game's own art. The other titles and icons are his.

| File | His file | SHA-256 |
| --- | --- | --- |
| `more-controls/English.png` | `English/More Controls - EDIT.png` | `4e24650b6d065ef56ff0758ec96bba9b265eb0ed0d418327ccdf83bf8cc0e928` |
| `more-controls/French.png` | `French/More Controls - EDIT.png` | `c6cef549285a2fb45d3448d69977559ceffc6ed9e85360ad9ae60733d627f9d0` |
| `more-controls/German.png` | `German/More Controls - EDIT.png` | `fbdcd9cc5a4de373919a225aaeb366e0c4708aee316ab85ceb4d5cd84d3ae867` |
| `more-controls/Italian.png` | `Italian/More Controls - EDIT.png` | `ddf149680be9b195256959c3504c21591aadcd3cb49433072347872e0f7250f2` |
| `more-controls/Japanese.png` | `Japanese/More Controls - EDIT.png` | `0225a0e2700b25e9e237872ece0604c0ec65d379ad95636128b67a5d8d31d2d1` |
| `more-controls/Spanish.png` | `Spanish/More Controls - EDIT.png` | `546273810ac7c04630158361ca8cfff1ffbc9725eb0cb67f28374df4b2ab30cc` |

They are embedded in the build (`include_bytes!` in
`crates/zakuro-core/src/aim_mouse/generated_rows/darkshade.rs`, the only code
that reads them). At launch a Row's line is put into the game's 4-bit label
atlas the way his own importer does it (`(alpha + 8) // 17`). The files
themselves are never written.

The locales map to his languages as in his package: `us` and `eu` English,
`us_fr` and `eu_fr` French, `eu_de` German, `eu_it` Italian, `us_es` and
`eu_es` Spanish, `jp` Japanese.

Used now: the Motion Control Row (his stable id 4), the generated Row bound
to the port's gyro aiming.
