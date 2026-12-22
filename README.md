# Quellraum — All-in-One Desktop-Lernplattform (Python · Java 21 · C++20)

**Quellraum** bündelt alle drei Programmiersprachen samt ihrer Laufzeiten direkt im fertigen Desktop-Installer – Nutzer laden nur noch **eine einzige Datei** herunter, starten die App und können sofort **100 % offline** loslegen:

- **Python 3.12 (integriert)** — 40 Kapitel · 120 Zusatzübungen · 40 Quizze · 100 Tagesaufgaben · 75 Levelpfad-Stufen (12 Welten) · 12 Bugs · 16 Rätsel
- **Java 21 LTS (integriert, Temurin JDK)** — 30 Kapitel · 90 Zusatzübungen · 30 Quizze · 60 Tagesaufgaben · 50 Levelpfad-Stufen (10 Welten) · 12 Bugs · 16 Rätsel
- **C++20 (integriert, Zig `c++` / Clang)** — 30 Kapitel · 90 Zusatzübungen · 30 Quizze · 60 Tagesaufgaben · 50 Levelpfad-Stufen (10 Welten) · 12 Bugs · 16 Rätsel

---

## Wie das All-in-One-Bundling funktioniert

Im GitHub-Actions-Workflow (`.github/workflows/release.yml`) lädt `scripts/fetch_runtimes.py` automatisch für jede Zielplattform (macOS Apple Silicon, macOS Intel und Windows x64) die passenden portablen Pakete in `src-tauri/runtimes/` herunter, bevor Tauri den Installer baut:
1. `src-tauri/runtimes/python` — portables Python 3.12 (`python-build-standalone`)
2. `src-tauri/runtimes/java` — portables Java 21 JDK (`Eclipse Adoptium Temurin`)
3. `src-tauri/runtimes/zig` — portabler C++20-Compiler (`zig c++` mit Clang/LLVM + libc++)

Beim Start erkennt Quellraum zuerst die eingebauten Laufzeiten (Anzeige oben rechts: **„integriert“**) und fällt nur bei lokalen Entwicklungsstarts ohne gebündelten Ordner automatisch auf installierte System-Tools zurück.

*(Hinweis zum ersten C++20-Start: Beim allerersten Kompilieren baut Zig einmalig die C++-Standardbibliothek in den lokalen Cache – danach läuft jeder C++-Run in unter einer Sekunde.)*

---

## Fertige All-in-One-Installer über GitHub Actions bauen

1. Neues GitHub-Repository anlegen (z. B. `quellraum-desktop`) und den Inhalt dieser ZIP-Datei hochladen.
2. Unter **Settings → Actions → General → Workflow permissions** auf **Read and write permissions** stellen.
3. Unter **Actions → Quellraum All-in-One Release** auf **Run workflow** klicken (oder `git tag v5.0.0 && git push origin v5.0.0`).
4. Nach ca. 10–15 Minuten stehen unter **Releases** die fertigen All-in-One-Installer bereit:
   - **macOS (Apple Silicon & Intel):** `.dmg`
   - **Windows:** `.msi` / `.exe`

## Lokal bauen (optional)

```bash
python3 scripts/fetch_runtimes.py auto
npm install
npm run build
```
