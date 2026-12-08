# qim8x8 – robuste Bild-Steganografie in Rust

`qim8x8` versteckt kurze Textnachrichten verschlüsselt in Fotos. Im Modus
**`photo`** überlebt die Nachricht den Versand über WhatsApp als normales Foto,
also eine erneute JPEG-Komprimierung. Im Modus **`file`** wird verlustfrei
eingebettet, für den Versand als Dokument.

## Aufbau

| Crate | Inhalt |
|---|---|
| `crates/qim8x8-core` | Bibliothek: Krypto, Container, LSB, DCT, QIM, Reed-Solomon, Channel-Matching, Analyse. Keine Datei- oder Konsolen-I/O, keine Threads, damit später ein WASM-Build möglich ist. |
| `crates/qim8x8-cli` | Kommandozeile `qim8x8` (clap) |

Der Code enthält kein `unsafe` (`unsafe_code = "forbid"`), und
`cargo clippy --all-targets -- -D warnings` läuft ohne Warnungen durch.

### Gewählte Crates

| Crate | Warum |
|---|---|
| `argon2` 0.6, `chacha20poly1305` 0.11 (RustCrypto) | gepflegte, reine Rust-Implementierungen, auditiert, WASM-tauglich |
| `rand_chacha` 0.10 / `rand_core` | ChaCha20-PRNG mit festem Seed und Stream-Trennung, reproduzierbar auf allen Plattformen |
| `getrandom` 0.4 | Salt und Nonce aus dem Zufallsgenerator des Betriebssystems (unterstützt auch WASM) |
| `flate2` mit `rust_backend` (miniz_oxide) | Deflate ohne C-Abhängigkeit |
| `image` 0.25 (nur `png`, `jpeg`) | Standard-Crate für Bilder; enthält JPEG-Encoder und -Decoder (zune-jpeg) sowie Lanczos-Skalierung |
| `clap` 4, `rpassword` 7, `zeroize` | CLI, verdeckte Passwort-Eingabe, Löschen des Passworts aus dem Speicher |
| `thiserror` 2, `proptest` 1 | Fehlertypen, Property-Tests |

DCT und Reed-Solomon sind selbst implementiert. Die DCT ist eine orthonormale
8×8-DCT-II, also exakt die Skalierung der JPEG-FDCT. Reed-Solomon arbeitet über
GF(256) mit dem Polynom 0x11d und decodiert mit Berlekamp-Massey, Chien-Suche
und Forney. Die vorhandenen RS-Crates sind entweder nicht mehr gepflegt oder
können nur Auslöschungen korrigieren (`reed-solomon-erasure`). Beide Teile
zusammen sind etwa 250 Zeilen und durch Tests abgedeckt.

## Pipeline

1. Text (UTF-8) → Deflate, aber nur, wenn das Ergebnis kleiner wird (Flag im Header)
2. Argon2id (19 MiB, 2 Iterationen) mit zufälligem 16-Byte-Salt → Schlüssel;
   XChaCha20-Poly1305 mit zufälliger 24-Byte-Nonce. Der Header ist als AAD mit
   authentifiziert.
3. Container: `"Q8"` | Version | Modus | Flags | Länge (u32) | Salt | Nonce | Ciphertext+Tag.
   Der Overhead beträgt 65 Byte.
4. Ein zweiter Argon2id-Schlüssel (festes, domänengetrenntes Salt) seedet einen
   ChaCha20-PRNG. Daraus werden die Reihenfolge der Einbettungspositionen und, im
   Modus photo, die QIM-Dither-Werte erzeugt.

**Modus `file`:** LSB in R/G/B an pseudozufällig permutierten Positionen
(Fisher-Yates, nur der benötigte Teil). Ausgabe als PNG; ein Alpha-Kanal bleibt
erhalten.

**Modus `photo`:**
1. EXIF-Ausrichtung anwenden, auf maximal 1600 px (lange Seite) skalieren
   (Lanczos3) und mittig auf ein Vielfaches von 8 zuschneiden
2. YCbCr (JFIF); verändert wird nur Y
3. DCT-II je 8×8-Block
4. QIM mit Dither in den Zickzack-Koeffizienten 4 und 5, also (1,1) und (0,2),
   Schrittweite Δ = 28
5. Präambel (Länge + 8 RS-Paritätsbytes, mehrfach wiederholt), danach der Container
   in RS-Codewörtern (≤ 255 Byte, 32 Paritätsbytes), byteweise verschränkt
   (Interleaving). Jedes Bit wird mindestens 3-mal wiederholt; ist mehr Platz da,
   wird der Faktor automatisch erhöht. Beim Auslesen ergibt der Abstand zum
   QIM-Gitter einen Soft-Wert in [−1, 1]; die Wiederholungen werden aufsummiert
   (gewichtete Mehrheitsentscheidung).
6. Channel-Matching: JPEG mit Ziel-Qualität kodieren → dekodieren → nochmals
   kodieren und dekodieren (wie beim Weiterleiten durch WhatsApp) → Bits prüfen →
   Koeffizienten mit falschem Bit oder knappem Abstand nachverstärken
   (Vorverzerrung um 60 % des gemessenen Fehlers). Das wiederholt sich, bis alle
   Bits stimmen oder 10 Iterationen erreicht sind. Weil im Pixelraum gemessen wird,
   ist Clipping bei 0/255 und durch die Chroma-Umrechnung automatisch berücksichtigt.
7. Ausgabe ist die beste Iteration als JPEG in Ziel-Qualität (Standard 75).
8. Alle Blöcke werden in Schlüssel-Reihenfolge genutzt; eine texturabhängige
   Auswahl gibt es noch nicht.

## Bedienung

```bash
cargo build --release
```

```bash
# Einbetten (Passwort wird interaktiv abgefragt)
qim8x8 embed --mode photo -i urlaub.jpg -o versand.jpg --message "Treffen um 18 Uhr"
qim8x8 embed --mode file  -i urlaub.jpg -o versand.png --message-file brief.txt

# Auslesen (der Modus wird automatisch erkannt)
qim8x8 extract -i empfangen.jpg

# Kapazität
qim8x8 capacity -i urlaub.jpg [--mode file] [--delta 28 --coeffs 4,5 --repetition 3 ...]

# Neukomprimierung simulieren (optional mit Herunterskalieren)
qim8x8 simulate -i versand.jpg --quality 60..90 [--step 5] [--resize 1280]

# Echtes WhatsApp-Bild auswerten
qim8x8 analyze --original versand.jpg --received whatsapp.jpg
```

Wer beim Einbetten im Modus photo von den Standardwerten abweicht (`--delta`,
`--coeffs`, `--repetition`, `--ecc`), muss beim Auslesen dieselben Werte angeben.
`--max-side`, `--quality` und `--iterations` betreffen nur das Einbetten.

Für Skripte kann das Passwort über die Umgebungsvariable `QIM8X8_PASSWORD`
übergeben werden. Als Kommandozeilenargument wird es bewusst nicht angenommen.

**Falsches Passwort:** Das Passwort bestimmt auch die Einbettungspositionen.
Deshalb lassen sich „falsches Passwort“, „keine Nachricht“ und „Bild zu stark
beschädigt“ im Modus photo nicht unterscheiden; alle drei ergeben denselben
definierten Fehler (`NoMessage`). Kann der Container gelesen werden, die
Authentifizierung schlägt aber fehl, kommt `WrongPassword`. In keinem Fall gibt
es einen Panic.

## Tests

```bash
cargo test                 # alle Tests (~5 s)
cargo clippy --all-targets -- -D warnings
cargo run --release -p qim8x8-core --example measure   # Parameter-Sweep
```

- Unit-Tests: DCT-Roundtrip und Orthogonalität, RS-Korrektur bis t = Parität/2,
  QIM, Interleaving, Container-Manipulation, DQT-Parser und Qualitätsschätzung,
  Fehlermodell
- Roundtrip in beiden Modi mit Umlauten, Emojis und CJK; PNG- und JPEG-Eingabe;
  Skalierung und Zuschnitt; Kapazitätsgrenze
- Property-Tests: zufällige Nachrichten und Passwörter (Container, file, photo);
  zufällige Bytes als Eingabe führen nie zu einem Panic
- Robustheit: drei synthetische Motive (ruhig, unruhig, gemischt mit
  gesättigten Flächen) → einbetten → JPEG bei Qualität 70/75/85 → Extraktion;
  außerdem doppelte Neukomprimierung (80 → 72)
- Falsches Passwort, Müll-Eingaben, zu kleine Bilder, ungültige Parameter →
  definierte Fehler

Die Testbilder sind synthetisch erzeugt, weil das Repository keine Fotos
enthält. Messungen an echten WhatsApp-Bildern stehen noch aus, siehe unten.

## Messergebnisse (synthetische Bilder, 1600×1200)

Kapazität mit Standardparametern (Wiederholung ≥ 3): **1991 Byte** Klartext
(ein 3000×2000-Foto wird auf 1600×1064 verkleinert und fasst dann 1755 Byte).
Mehr Platz als nötig wird automatisch in zusätzliche Wiederholungen gesteckt.
Gemessen wurde mit einer Nachricht von etwa 130 Byte; angegeben ist die
Roh-Bitfehlerrate nach Neukomprimierung, „+“ bedeutet, dass die Fehlerkorrektur
erfolgreich war:

| Δ / Koeff. | Motiv | PSNR | q60 | q70 | q75 | q85 |
|---|---|---|---|---|---|---|
| 16 / 4,5 | gemischt | 43.0 dB | 0.25 + | 0.047 + | 0.0003 + | 0.036 + |
| 24 / 4,5 | gemischt | 42.0 dB | 0.045 + | 0.0043 + | 0.0000 + | 0.0006 + |
| **28 / 4,5** | ruhig | 43.6 dB | 0.016 + | 0.0004 + | 0.0000 + | 0.0001 + |
| **28 / 4,5** | unruhig | 25.9 dB* | 0.010 + | 0.0016 + | 0.0000 + | 0.0001 + |
| **28 / 4,5** | gemischt | 41.5 dB | 0.011 + | 0.0008 + | 0.0000 + | 0.0001 + |
| 32 / 4,5 | gemischt | 41.0 dB | 0.0022 + | 0.0004 + | 0.0000 + | 0.0001 + |
| 28 / 3,4 | gemischt | 41.5 dB | 0.027 + | 0.0012 + | 0.0000 + | 0.0001 + |

\* Der PSNR beim unruhigen Motiv wird vom JPEG-Verlust des Rauschens bestimmt,
nicht von der Einbettung.

Channel-Matching (Beispiel gemischt, Δ = 28): falsche Roh-Bits pro Iteration
74 → 15 → 5 → 1 → 0. Ohne Schleife bleiben 73 falsche Bits (Clipping an der
weißen Scheibe).

Bei einem 3000×2000-Testfoto (Δ = 28) war die Nachricht bis hinunter zu
Qualität 50 lesbar (Roh-BER 0,12), ebenso nach Herunterskalieren auf 1280 px
und Neukodierung mit Qualität 70.

**Standardwerte:** Δ = 28, Koeffizienten 4,5, Wiederholung ≥ 3, RS-Parität 32,
Qualität 75, max. 1600 px, 10 Iterationen. Δ = 24 ist weniger sichtbar, aber bei
Qualität ≤ 70 schon spürbar schwächer. Δ = 32 lohnt sich, wenn WhatsApp
deutlich unter Qualität 70 komprimiert.

## Nächste Schritte

- Echte WhatsApp-Testbilder mit `analyze` auswerten und die Standardwerte daran
  anpassen. Die Vorschläge von `analyze` beruhen auf einem einfachen
  Gauß-Rauschmodell und sind eher eine Orientierung.
- Texturabhängige Blockauswahl, die der Decoder auch nach der Neukomprimierung
  reproduzierbar trifft
- WASM-Build des Core
