# Changelog

All notable changes to this project are in this file. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.9] - 2026-12-30

### Changed

- Card reading uses less processor time between pick screens: the regular check captures only the middle part with the cards, about 31% of the area. When it sees cards, or when that part is dark or does not change, Hexsight takes the whole capture as before.
- The icons load up to 6 at a time, so the augment icons of the first start are ready several times sooner. An icon that no view waits for draws no new frame, so the first start also uses less processor time.
- Developer build: `cargo test` optimizes the crates that do the layout and image work, and writes no debug data. The test suite runs about 5 times faster. The first build after a clean takes about 17% longer. `cargo build` and the release build do not change.
- Reading the cards uses less processor time: the title band is resized row by row with SSE2 instructions. The resized image has the same bytes as before.
- Reading the cards uses less processor time when much text is on the screen: the card matcher compares names with a bit-parallel method. It finds the same cards with the same scores as before.
- Hexsight shows the saved names, tiers and builds at once at the start, also when they are old, and gets the new data behind them. Before, a start with old data waited for each download first: about 2 seconds on a fast network, 6 seconds on a slow one, and up to 3 minutes when a server did not answer. The new data replaces the old data when it arrives, without a restart. When a new version of the stats arrives in champ select, Hexsight also writes the item sets of your champion again.
- The saved stats of a champion no longer download again after 6 hours. The files of one aramkit version never change, and a new version has new files. A start with old data sends about half of the requests.
- The verdict line on the pick card now describes the cards and gives no command: "X: clear best" in place of "Take X: clear best", and "X: the only good card" in place of "Keep X, reroll the others".

### Added

- The X hides Hexsight in the Windows notification area. Click the icon to open the window. Right-click it to open the menu or quit.
- Settings > Card marks has a new switch, "Show a one-line card summary". It turns the verdict line off. It is on by default.

### Fixed

- The reason under a card now always agrees with its letter. When your items, the pick screen or the enemy team move the letter, the line says what moved it ("Late in the game for it", "Good against their tanks"). Before, a B could still say "Wants AD, you deal AP", and a C "Fits your ultimate". A few cards have only a reason that does not match their letter: they show the place of the card ("Left") instead.
- When Hexsight has read only two of the three cards, or a card is too new for the coach, the pick card gives letters to the cards that it knows, but no verdict line and no S. Before, it could tell you to reroll a card that it had not read.
- A cheap part such as Cloak of Agility no longer raises the letter of crit cards. Only finished crit items count, one letter at most, and Hexsight no longer counts the same item for crit and again for your build. Two finished crit items still make crit cards a real fit.
- When the check for a new version gets no answer from GitHub, Hexsight tries again after 5 minutes, and then with longer pauses up to an hour. Before, it waited 24 hours, and an old saved answer could hide the failure.
- When another program holds the file of your saved games at the start, Hexsight no longer writes a new list over it. It keeps the new games in memory, reads the file again, and saves the old and the new games together.
- When the settings file cannot be read, Hexsight keeps a copy as `settings.bad.json` before it writes the defaults.
- After a crash of the League Client, Hexsight no longer waits for two dead ports in each pass. A click on Reload answers at once, and the log no longer fills with timeout lines. A client that restarts, and a game that runs without the client, show within about 1 second.
- After you close the client, Hexsight uses less of the processor: it searches the list of running programs every 30 seconds, not every 3 seconds, when it knows the League folder. A League install in a second folder can show up to 30 seconds after its start.
- The data cache no longer grows with each new version of the stats. After the stats index loads, Hexsight deletes the stats files of the versions that the index does not list any more. Before, each file stayed for 45 days, and the cache could pass 500 MB. The first start after the update also deletes the old files that are there already. The icons, the names and the stats in use stay, so a start without a network works as before.
- An icon, or the stats of a bench, team or enemy champion, that fails to download now tries again on its own, a few times with a growing pause. Before, it could stay away for the whole session.

## [0.1.8] - 2026-12-21

### Changed
- The badges on the game cards are on by default, so that the coach letter shows on each card in the game. This applies to a new install. An update keeps your saved settings, and 0.1.7 saved this switch as off: turn it on in Settings > Card marks.
- The bench grid in champ select shows the champions in the same order as the bench in the game. It no longer sorts them by tier. The best swap keeps its green glow.
- The card letter (S, A, B or C) now comes from a coach engine with reviewed facts for all 244 Mayhem cards and reviewed traits for every champion. It reads your champion, the facts of each card, your items, your allies, the pick screen and, in a game, the enemy team (tanks, healers, a fed enemy, the damage mix, poke). The pick card shows the letter, the strongest reason as the second line, and one line for the whole screen: the clear best card, a close call between two cards, or "All weak: a reroll is worth it". No win rate, pick rate or placement goes in, and no card shows a number.
- The coach reads your items and your allies from the same player list as the item tips. With every suggestion setting off, Hexsight does not read that list, and the letter then uses your champion, the cards and the pick screen only.
- The card letters now come from a table of fit letters for every champion and card, read from the game texts. No rate goes in.
- The facts of the cards check the fit table: a card that needs terrain, a channel, a spin, a slow or hard crowd control gets at most a B on a champion without it, and that need is its first reason.
- The top letters are gold, bold and larger: S+ and S of the tiers and the S of the card letter use one strong gold, and their letter is about a third larger than A, B, C and D, on the pick card, the overlay strip, the game badges and the champ select badges. Before, S+ was violet, the S of the card letter was sky blue, and every letter had the same size. A, B, C and D do not change.
- Every card mark is on by default: "Highlight top-tier cards" (the green frame and "top" on the S cards), "Show pair hints", and "Mark augments that fit your build", next to the badges and your own past picks. None of them shows a number. Each one keeps its own switch in Settings > Card marks, and an update from 0.1.7 keeps the saved state, which is off if you never changed it. The group title is now just "Card marks" ("Kart işaretleri").
- New logo: a hexagon with an eye and a gold star. The exe icon, the window icon, the mark in the title bar and the overlay, and the icon of the project page use it. The small icon sizes are drawn on their own, so they stay sharp. The SVG files, the light versions and the palette are in `assets/brand`. In the icon sizes of 32 pixels and larger, the mark fills the frame.

### Added
- A new verdict line on the pick card: when exactly one card is good (S or A) and every other card is weak (C), it says "Keep X, reroll the others" ("X kalsın, gerisini yenile"). It says nothing about the odds of a reroll or if one is left.
- Developer tool: the fit table keeps a hash of each card text and each champion text that its letters come from. `tools/coach_fit.py --stale` lists the cards and champions whose text changed after a patch, so only those are read again. `tools/coach/fit_overrides.json` holds single corrections from real games, which the tool applies on top of the table (empty for now).

## [0.1.7] - 2026-12-12

### Added

- Champ select shows a team mix hint: the card "Team" says when your team is short of AP or AD, or has no frontline, and a bench or offer champion that fills the gap gets a small chip ("adds AP", "adds AD", "frontline"). It is Hexsight's own rule on roles, never a rate, and it sends no call.
- My games has a fourth tab, "Records": your most kills, best KDA, longest game, longest win streak, most games in a day, and most damage, each with the champion and the date. It follows the period chips. The after-game card shows a "New record" chip when the game set one. It uses only your own games.
- After a game, the card shows a "Match report": your damage to champions, damage taken, heals and shields on allies, and gold, each with your place among the 10, and up to two rule tips. My games keeps only your own numbers. The client may send no heal or shield numbers for allies. Then the report has no heals row.
- The card "Augments" now turns orange and says "Pick screen may be waiting (level N)" when a pick screen may wait for you. The overlay pill says "pick may wait" while you are dead. It is a guess from the cards that Hexsight saw: it shows only when the capture is healthy, and it ends when the next offer is seen or the wait gives up.
- The card "This game" now shows the item gold of both teams with a two-color bar, and a "Grievous Wounds" row that says how many players on your team own an item that cuts healing. The second row shows only when the enemy has a healer.
- A pick card now shows a rarity dot (silver, gold or prismatic) before the name, and a "Quest" chip after the name of a quest augment. The data is static: no rates.
- A pick card now shows how often you took the card before: with this champion, or else with any champion. These are your own counts from My games, never a rate. A new switch in Settings > Card marks turns the line off.
- Hexsight now has its own rule engine for card letters S, A, B and C. It reads your champion, the kind of the card and the enemy team, never a win rate.
- The pick card, the overlay strip and the game badges now show the Hexsight letter (S, A, B or C) in place of the data tier, with the first reason as the second line. When no card fits, the pick card says that you can reroll once. Settings > Card marks shows where the letter comes from. No view shows a rate tier.

### Fixed

- When the League Client restarts on a new port, Hexsight now reads the lockfile again and connects to the new port. Before, Hexsight kept the old port, and the shop item sets and the client data stopped until a restart of Hexsight.

## [0.1.6] - 2026-12-02

### Fixed

- Clicks on the bench, the trade buttons, "Update now" and the item set now work at once, not at the next poll. A game that ends while the client does not answer now ends correctly, so "Update now" turns on again.
- A short loss of the client or of the game data in a game no longer resets the game. The pick count, the recap and the overlay stay.
- A game that ends while the client does not answer is still saved in My games.
- An augment offer that Hexsight read just before the game ended no longer shows after the game.
- After the fourth pick screen, Hexsight looks for pick cards less often.
- A moved overlay keeps its place when you close it with the hotkey or switch to the main window. Before, only the lock button saved the place.
- The overlay that opens by itself in a game stays open through a short loss of the game data.
- A shop item set that Hexsight could not write gets a new try in the same champ select. A failed cleanup gets a new try in the next champ select.
- A failed update check keeps the known new version, so "Update now" stays.
- If a new version closes within its first minute at two starts in a row, the next start goes back to the old version. This works from the update after 0.1.6 on.
- The refresh button no longer makes the icon and image downloads ignore their cache while one data host is down.

## [0.1.5] - 2026-11-09

### Added

- The "Update now" button in the footer and in Settings. It downloads the release exe from GitHub, checks its SHA-256 hash and size, swaps it in, and restarts Hexsight. If the new copy does not start, the old exe comes back. The button is off in champ select and in game. With "Check for new versions" off, Hexsight sends no request. A folder that Hexsight cannot write to shows the download page link instead.

### Note

- This version still needs a manual download. The button works from 0.1.5 on, for the next update.

## [0.1.4] - 2026-11-08

### Added

- The My games page shows your stats. Period chips (Today, 7 days, 30 days, All) set the range. A profile header shows your win rate, your streak, your average kills, deaths and assists, your KDA, your average game length, your last 10 results and a form line.
- Three tabs: Games, Champions and Augments. The Augments tab shows how often you picked each of your own augments and how many of those games you won, as counts only, with no percent.
- Champion highlights show your best and most played champions. Tap a champion or an augment to filter the list. All of it is computed on your PC from your own history, and nothing leaves it.

### Changed

- The Settings page is more compact. The notes move into hover tips. Advanced and About are folded. The card marks sit in one group. The build line and the tips line are merged. The keycap of a hotkey is the button that changes it. Move and reset share one row.

## [0.1.3] - 2026-11-08

### Added

- In champ select, a "Teammates" strip under the bench shows your teammates' champions with their tier badges. Click a teammate to ask for a trade, and click again to take the request back. A teammate who cannot trade shows dim.
- The "Next items" card follows the build path that you are on. After your first finished item, the header says "On your Malignance path" when Hexsight is sure of the path, and the next items come from it. A path that you leave is let go.
- A line under the item tips shows the next steps, for example "Then: Rabadon's Deathcap → Void Staff". It never lists more items than your free slots hold, and it is hidden when your slots are full.
- A rule for the fed enemy: when it deals mostly magic or mostly physical damage, the tips add a resist item with the reason "vs fed Syndra (9/1)". The summary line names its build, for example "Fed: Caitlyn 9/1/4 · 3 crit items".
- While you are dead, the overlay and the main window say who killed you: "Killed by Zed · 9/2/4 · 85% AD" or "Zed killed you 3 times". Hexsight names a killer only when exactly one enemy got a kill and no teammate died in the same moment. That enemy can raise a resist item with the reason "Zed killed you".
- The reasons of the rules name the enemies: "Amumu and Nautilus are tanky", "Soraka and Aatrox heal", "Vel'Koz, Lux: 70% AP". The overlay cells show their faces and a short word. When the names do not fit, the count form shows.
- While you are dead, a tip that your gold now pays for glows green, and its dot pulses twice.
- The tooltip of the summary card shows your own armor and magic resist.
- A tip that you cannot pay for yet names the part that your gold pays for now. The overlay shows it as a small icon.
- The overlay cells show the gold that is missing for an item, for example "-700".

### Changed

- The damage mix of the enemy team uses each enemy champion's damage split from the build data and the gold of its damage items, so it is right from the start and a support with few items counts less than a carry.
- The armor and magic resist tips look at your own armor and magic resist. With a lot of armor, they no longer ask for more.
- The resist and penetration bonus is half when you own one such finished item, and none with two.
- When the enemy team deals mostly magic or mostly physical damage and your build has no item with that resist, the tips add one resist item that fits your build.
- The item that cuts healing also comes for one healer when that healer is the fed enemy, and the reason then says "vs a fed healer". The rule stays only while that healer is still ahead.
- Before your first finished item, no rule lifts a tip above the first core item, and a rule tip takes the third place only when its points are close to the next item.
- Your AP or AD class and the tank build come from the core items of your build.
- The basic Boots no longer count as a pair of boots, so the boots upgrades stay in the tips.
- Hexsight reads the players' items each second while you are dead and for 10 seconds after a purchase, and a purchase of 150 gold now counts.
- The overlay cells say "fits an augment" for an item that pairs with an augment. The main window still shows the augment name.
- The footer of the main window shows the patch and the day of the data, for example "Patch 16.22 · Data: Oct 25" ("16.22 yaması · Veri: 25 Eki"), or "Today" and "Yesterday". The game count moves to the tooltip.
- Turkish: clearer words for healers ("iyileştiriyor"), crit items ("krit eşyası") and the killer cell ("öldürene karşı").

### Fixed

- Builds, item sets, later items and boots use the most played profile, route and items, not the ones with the best win rate. Rows with fewer than 300 games are left out. For Heimerdinger, the core is now Blackfire Torch, Liandry's Torment and Rylai's Crystal Scepter.
- The boots tip shows the most played pair of the build. Before, the cheaper pair could come first, for example Berserker's Greaves on Heimerdinger.
- The boots block says "most players skip them" only when half the players or more buy no boots.
- Doran's Blade, other parts with lifesteal, and Gluttonous Greaves no longer make an enemy a healer.
- A damage item with armor or magic resist, such as Zhonya's Hourglass, no longer makes an enemy count as tanky.
- A resist rule now always shows its item, also when the build has only a weak item of that resist.
- One tank or one healer reads as "vs 1 tank" or "vs 1 healer", not "vs 1 tanks".

## [0.1.2] - 2026-11-08

### Fixed

- Hexsight now finds an ARAM Mayhem game through the game itself when it cannot reach the League Client. Before, the window could stay at "League closed" for the whole game.
- When Hexsight cannot read the cards of a pick, it now says so and tells you to press the "Read the cards now" key. Before, it showed nothing.
- The note that card reading does not work now goes away when card reading works again.
- PRIVACY.md now says that the "Set to Borderless" button changes the window mode in `game.cfg`.

### Added

- `hexsight.log` gets one line each time the connection to the League Client changes. The line holds the port and the error, never the password.

## [0.1.1] - 2026-10-31

### Fixed

- The item tips no longer suggest an item that you already upgraded in the game. For example, Muramana now also counts as Manamune and Tear of the Goddess. The same applies to Seraph's Embrace and Fimbulwinter.

## [0.1.0] - 2026-10-29

First public release.

### Added

- Card reader for the ARAM Mayhem augment picks. It reads the offered cards from the game window with the Windows built-in OCR.
- Overlay strip at each pick screen: the tier letter, the number of games and a three-bar confidence meter for each card. A card with few games says "limited".
- Pick card in the main window with the augment names and icons.
- Optional marks, all off by default: a green frame on the top-tier cards, a pairs hint, and a mark for augments that fit your build.
- Champion select: the three offered champions, the bench as an icon grid with tiers, a one-click swap to the best bench champion, trade requests to accept or decline, the summoner spell pair, and the builds.
- Item sets in the in-game shop, one for each build of your champion.
- In-game tips: the next items with the gold you still need, the damage mix of the enemy team, and the most fed enemy.
- My games: win rate, last 10 results, a list of recent games with champion, K/D/A, length and augments, and your champions with an "All champions" switch. Games stay in `history.json` on your PC.
- English and Turkish interface. Auto follows the League Client language.
- Hotkeys you can change: F8 shows or hides the overlay, Ctrl+F8 unlocks it to move, F9 reads the cards now.
- Portable zip: with the file `Hexsight.portable` next to the exe, all data stays in a `Hexsight-data` folder next to it.
- Update check: at most once a day, Hexsight asks GitHub for the newest release.

### Notes

- Hexsight shows no augment win rates. There is no setting and no hidden mode for them.
- Hexsight does not read game memory, inject code, or send input to the game. It acts only when you click.
- Releases are not code-signed yet. Windows SmartScreen can warn at the first start.
