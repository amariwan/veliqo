# Roadmap v0.0.1 bis v0.1.0

Jede Version wird erst abgeschlossen, wenn ihr Exit-Gate erfüllt ist.
Nicht nativ nachgewiesene Fähigkeiten bleiben deaktiviert oder
experimentell; Sicherheits- und Kompatibilitätsregressionen blockieren
Releases unabhängig vom Speichergewinn ([Vision](VISION.md) §24,
[Release-Engineering](docs/RELEASING.md)).

Statusbegriffe folgen dem [Trust Center](TRUST.md): **Verified**
(genannter Check bestanden), **Partially verified** (nur Teilmenge),
**Unverified**, **Unsupported** (deaktiviert). Aussagen je Version
sind an die Revision gebunden (INV-011); ein Gate ohne Evidenz gilt
als nicht erfüllt.

> **Nummerierung:** Die Folgen 0.0.1–0.0.9 und 0.1.0 sind
> Meilensteine, keine SemVer-Stabilitätsversprechen. Nach SemVer
> Item 4 ist 0.y.z „initial development": Anything MAY change at any
> time, the public API SHOULD NOT be considered stable; erst 1.0.0
> definiert die öffentliche API. Ein „Einfrieren" vor 1.0.0 bedeutet
> daher nur: keine undokumentierten Brüche innerhalb der Linie.

| Version | Meilenstein | Stand (revisiongebunden) |
|---|---|---|
| [v0.0.1](#v001--trusted-foundation) | Trusted Foundation | in Qualifizierung — Decision `NOT READY FOR RELEASE`, Veröffentlichung nicht autorisiert |
| [v0.0.2](#v002--mutation--recovery) | Mutation & Recovery | teilweise verifiziert (Prozessabbruch); Stromausfall unverifiziert |
| [v0.0.3](#v003--native-filesystem-backends) | Native Filesystem Backends | Capabilities nativ geprüft; Produktions-Mutationen deaktiviert |
| [v0.0.4](#v004--detection--storage-intelligence) | Detection & Storage Intelligence | implementiert, teilweise verifiziert |
| [v0.0.5](#v005--performance--accounting) | Performance & Accounting | implementiert, teilweise verifiziert; Geräte-Attribution unbekannt |
| [v0.0.6](#v006--adaptive-runtime) | Adaptive Runtime | implementiert, Wirkung nicht allgemein belegt |
| [v0.0.7](#v007--public-sdk--cli) | Public SDK & CLI | SDK/CLI vorhanden; öffentliche Verträge nicht eingefroren |
| [v0.0.8](#v008--operational-reliability) | Operational Reliability | Index-Selbstheilung verifiziert; Doctor/Soak fehlen |
| [v0.0.9](#v009--release-qualification) | Release Qualification | geplant |
| [v0.1.0](#v010--validated-public-alpha) | Validated Public Alpha | geplant |

## v0.0.1 — Trusted Foundation

Release-Qualifizierung: sicherer Storage-Core, Datenintegrität,
native Validierung, Packaging und Veröffentlichung.

- Fail-closed Storage-Core mit Identitäts- und Metadatenprüfung vor
  jeder Mutation (INV-002, INV-004); Dry-run ohne Veränderung von
  Nutzerdaten.
- Native Validierung der unterstützten Operationen auf isolierten
  Testvolumes. Hinweis: Für das APFS-decmpfs-Schreibformat existiert
  kein öffentlicher Apple-Vertrag; verifiziert wird die
  Kernel-Lesbarkeit, Formatänderungen erfordern neue native Tests
  ([Native Storage Decisions](docs/research/native-storage.md)).
- Reproduzierbare Pakete in dokumentierter Reihenfolge, Release-Gate
  und Schutz der Freigabe (`cargo xtask release check --tag v0.0.1`,
  sauberer Checkout, Evidenz an der Kandidaten-Revision).

Exit-Gate: Workspace-Checks grün, Release-Artefakte und SBOM an der
Kandidaten-Revision verifiziert, unabhängiges Review vorliegend.
**Veröffentlichung (Commit/Tag/Push/Publish) nur mit expliziter
Autorisierung (INV-010) — sie ist ein autorisierter Schritt, kein
Terminzusagen.** Aktuell: `NOT READY FOR RELEASE`
(`release/evidence.json`).

## v0.0.2 — Mutation & Recovery

Crash Recovery, konkurrierende Schreibzugriffe, TOCTOU,
Fault Injection und Durability.

- Journal-Zustandsübergänge bei Abbruch und Wiederaufnahme prüfen;
  das formale Modell (TLA+) gilt nur für Prozess-Tod, nicht für
  Stromausfall, Page-Cache oder die APFS-Mutation selbst
  ([Known Limitations](docs/trust/known-limitations.md)).
- Identitätsprüfung unmittelbar vor der Mutation gegen Pfadwechsel
  und konkurrierende Writer absichern. Kein Schutz gegen jeden
  externen Writer ist beweisbar (INV-002, bekannte Grenze).
- Prozessabbruch und physischen Stromausfall getrennt nachweisen;
  Stromausfall nur auf dediziertem Testhost nach
  [Protokoll](docs/trust/physical-power-loss-protocol.md).

Exit-Gate: Recovery an jedem kritischen Zustandsübergang getestet —
je Backend getrennt, weil die Persistenzsemantik abweicht
(APFS-Replacement, `FIDEDUPERANGE` vergleicht atomar gegenüber
konkurrierenden Writes, ReFS Block Cloning hat **keinen**
Compare-and-Share-Vertrag). Unklare Zustände degradieren fail-closed.

## v0.0.3 — Native Filesystem Backends

Native Dateisystem-Backends, Capability Detection und
plattformspezifische Optimierung.

- Fähigkeiten pro Volume, OS-Version und Konfiguration zur Laufzeit
  prüfen; keine Gleichsetzung von API-Garantien zwischen Plattformen.
- Ist-Stand: Btrfs/XFS Compare-and-Share und NTFS-Capabilities sind
  auf gehosteten Native-Runnern geprüft, die Produktions-Mutation
  bleibt deaktiviert (Linux: nur Debug-Validierung in privaten
  Fixtures; Windows: keine bestehende Datei wird mutiert).
  ReFS ist ohne dedizierten Runner **nicht** release-gestützt.

Exit-Gate: Freigabe einer Produktions-Mutation je Backend erst nach
(1) metadata-erhaltendem Replacement, (2) Concurrency-Tests gegen
externe Writer und (3) Recovery-Nachweis nach v0.0.2. Bis dahin:
`Unsupported` statt Vermutung ([Native Filesystems](docs/native-filesystems.md)).

## v0.0.4 — Detection & Storage Intelligence

Intelligente Erkennung und Auswahl geeigneter
Storage-Optimierungen.

- Kandidatenerkennung nach Größe, Typ, Entropie, Duplikatpotenzial
  und erwarteter physischer Einsparung. Sampling ist nur
  Kandidatensignal: Gleichheit stellt allein der native
  Compare-and-Share bzw. die vollständige Inhaltsprüfung fest.
- Chunking (FastCDC/Gear) und Prognosen sind implementiert und
  gegen Referenz- bzw. Beobachtungsdaten kalibriert (P2-01, P2-02);
  fehlende Evidenz wird als Unsicherheit ausgewiesen.
- Deterministische Policy mit Reason Codes je Datei; keine
  Sicherheitsentscheidung durch undurchsichtige Modelle.

Exit-Gate: Auswahlentscheidungen reproduzierbar und je Datei
erklärbar; falsch-positive Kandidaten fallen fail-closed zurück.
Offen bleibt die Kopplung der Planungsdaten an native
Freigabe-Nachweise je Backend (v0.0.3).

## v0.0.5 — Performance & Accounting

Performance, Ressourcenverbrauch und nachvollziehbare
Speicherersparnis.

- Scan-, Optimierungs- und Zugriffsleistung getrennt messen.
  Ist-Stand: Warmer Scan ≈3,25× schneller als Baseline — unter dem
  Zielkorridor 10–100× ([Vision](VISION.md) §22); diese Lücke ist
  als offener Befund zu führen, nicht wegzudokumentieren.
- Ressourcenbudgets (CPU, RAM, I/O) sind implementiert und begrenzt
  belegt; sie begrenzen nicht Gesamt-RSS, OS-Cache oder
  Gerätebandbreite.
- Logische Bytes, allokierte Bytes (inkl. geteilter Anteile) und
  physikalische Freigabe getrennt ausweisen. Geräte-Level-Attribution
  ist plattformseitig teils **unbekannt** und wird als Unsicherheit
  berichtet, nie als exakte Veliqo-Einsparung.

Exit-Gate: Physische Freigabe auf isolierten Testvolumes gegen
Referenzmessung belegt, soweit attribuierbar (P0-04); Rest als
Unsicherheit deklariert. Keine scheinpräzise Einsparstatistik.

## v0.0.6 — Adaptive Runtime

Adaptive Entscheidungen anhand tatsächlicher System- und
Dateieigenschaften.

- Profile (Conservative/Balanced/Adaptive/Maximum Savings),
  Ressourcenbudgets und druckabhängige Zurückstellung sind
  implementiert. Bekannte Grenzen: I/O-Druck wird vom Kostenmodell
  nicht gemessen; ein genereller Speedup des ressourcenaware Pools
  ist nicht belegt (überlappende Messbereiche) — daraus darf keine
  Performancegarantie abgeleitet werden.
- Automatisierung bleibt standardmäßig deaktiviert und ausdrücklich
  zu aktivieren (explizites `runtime enable`/Installieren).

Exit-Gate: Adaptive Entscheidungen gegen statische Profile mit
kontrollierten Benchmarks als besser oder gleichwertig belegt,
Sicherheitsgrenzen unverändert (INV-001, INV-012).

## v0.0.7 — Public SDK & CLI

Öffentliche Schnittstellen, SDK, CLI und Integration externer
Anwendungen. SDK-Fassade (`veliqo`: `Optimizer::simulate`,
`optimize`, `optimize_with_progress`, Konfigurations- und
Reporttypen) und CLI (Standardlauf über Pfade plus Flags wie
`--dry-run`/`--recover`/`--json` und Subcommands `sparse-plan`,
`content-plan`, `runtime`, `db`) existieren bereits seit v0.0.1 als
publishable Pakete.

- Diese Version friert die **vorhandene** Oberfläche als
  dokumentierte Schnittstelle ein und versioniert Konfiguration
  sowie JSON-Reports (`schema_version`). SemVer 0.x bleibt
  definitionsgemäß instabil: Brüche sind erlaubt, müssen aber als
  neue Version mit Changelog erscheinen.

Exit-Gate: Öffentliche API vollständig dokumentiert, keine
undokumentierten Brüche gegenüber der Vorversion, Kompatibilität
der CLI-Syntax und Report-Schemas nachgewiesen.

## v0.0.8 — Operational Reliability

Zuverlässigkeit im laufenden Betrieb, Diagnose und praktische
Belastungstests.

- Ist-Stand: Index-Wiederherstellung nach Korruption/abbruch ist
  verifiziert (P1-06); Diagnose stützt sich heute auf Journal-Inspektion,
  `db`-Subcommands und verbose Reports. Ein Produkt-Doctor und
  Soak-/Langzeittests existieren nicht — sie sind der verbleibende
  Lieferumfang dieser Version.
- Selbstheilung betrifft nur Engine-Zustände (Index, Cache, Journal),
  niemals Nutzerdaten.

Exit-Gate: Beschädigte interne Zustände werden erkannt und ohne
Freigabe falscher Reparaturen wiederhergestellt; Belastungs- und
Langzeitergebnisse mit Grenzen dokumentiert ([Vision](VISION.md) §11).

## v0.0.9 — Release Qualification

Feature Freeze, vollständige Qualifizierung und Vorbereitung des
öffentlichen Alpha-Releases.

- Keine neuen Funktionen mehr; nur noch Qualifizierung, Nachweise
  und notwendige Korrekturen.
- Vollständiges Release-Gate inkl. unabhängiger Security- und
  Reproduktions-Reviews, reproduzierbarer Artefakte und
  Supply-Chain-Nachweise (SBOM/Abhängigkeitsprüfung).

Exit-Gate: Alle offenen Exit-Gates der Vorversionen geschlossen
oder ausdrücklich als nicht enthalten deklariert. Offene
Produktentscheidungen (z. B. macOS-Signierung/Notarisierung) sind
vor Freeze schriftlich zu entscheiden, nicht implizit anzunehmen.

## v0.1.0 — Validated Public Alpha

Erster belastbarer öffentlicher Alpha-Release mit klar definierten
und nachgewiesenen Garantien.

- Veröffentlichte Garantien decken sich mit den nativen Nachweisen
  der enthaltenen Backends; alles Übrige ist als experimentell oder
  deaktiviert gekennzeichnet. Alpha bleibt SemVer 0.x: als Alpha
  gekennzeichnet, kein Stabilitätsversprechen.
- Bekannte Grenzen, Ausschlüsse und Risiken sind dokumentiert
  ([Known Limitations](docs/trust/known-limitations.md) wird aus
  dem Alpha-Stand abgeleitet).

Exit-Gate: Öffentliche Alpha steht unter dem Release-Gate,
Pakete und Nachweise sind reproduzierbar, Autorisierung zur
Veröffentlichung liegt vor (INV-010).

## Recherche-Grundlage

- Semantic Versioning 2.0.0, Item 4 (0.y.z instabil; 1.0.0 definiert
  die öffentliche API) — https://semver.org/
- Meyer & Bolosky, FAST 2011 (praktische Deduplizierung);
  Xia et al., FastCDC, ATC 2016 — Kandidatenheurisistiken, keine
  Gleichheitsbeweise.
- Pillai et al., OSDI 2014; Mohan et al., OSDI 2018
  (Crash-Consistency): Persistenzreihenfolge und Crash-Tests sind
  je Zustandsübergang zu belegen; ein Journal allein garantiert
  keine Stromausfall-Durability.
- Apple APFS Reference: keine öffentliche decmpfs-Writerspezifikation.
- Linux `ioctl_fideduperange(2)`: vergleicht und teilt atomar
  gegenüber konkurrierenden Writes — plattformspezifisch, nicht
  übertragbar.
- Microsoft Block Cloning (ReFS): kein Compare-and-Share-Vertrag;
  Windows-Mutation bleibt bis zum eigenen Nachweis deaktiviert.
- Repo-intern: [Native Storage Decisions](docs/research/native-storage.md),
  [Working List Evidence](docs/mission/working-list-evidence.md),
  [Platform Validation](docs/trust/platform-validation.md).
