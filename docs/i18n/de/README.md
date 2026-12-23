---
translated_from: {source: ../README.md, sha256: 3dbeb66c18bbece0981427dddd9a3660ab32d139f0a2ec7b003112f6428c7550, lang: de}
---

# hlth — die Gesundheit der Plattform

**Eine Antwort, zu jedem Zeitpunkt, auf „Ist die Plattform gesund, und sind es die Provider, mit denen sie arbeitet, und wenn nicht, was genau ist kaputt“: Ein Health-Agent auf jedem Knoten prüft den Knoten und die Dienste, die AO betreibt, prüft die anderen Knoten, prüft die bei prvd registrierten Provider, fasst die Prüfungen in zwei Bereichen zusammen — AO-Health und Provider-Health — und meldet jede Änderung als Alarm.**

- Unabhängige Proben: Port, Unit, Anfrage, Quorum, Platte, Zertifikat, Secret vorhanden, Alter des Backups, Token gültig.
- Adapter übersetzen native Signale in einen Vertrag (`application/health+json`): den Knoten, Ceph, PostgreSQL / pg_auto_failover, Keycloak, Pomerium + HAProxy, Wiki.js, die GUI-Daemons und Engines von AO und die stehenden Läufe, die keinen Server haben (ein stehender Workflow `ao-wfen@<name>` aus dem Journal der Engine, die stehende Überwachung von moni so, wie moni sie meldet).
- Halten gegen Flattern (2 Läufe bis zum Fehler, 3 bis zur Erholung), jeder Knoten prüft jeden (ein stummer Agent wird von den anderen gemeldet), bekannte und akzeptierte Fehler mit Grund, Verantwortlichem und Prüfdatum.
- Das Verdichtungsmodell Prüfung → Dienst → Angebot → Bestand, abgeleitet aus den Deployment-Deklarationen; auf jeder Ebene wird die entscheidende Prüfung genannt.
- Provider-Health: jeder bei prvd registrierte Provider (die Verbindungen des Bestands), nach Provider-Klasse › Unterklasse › Provider — erreichbar, TLS, Anmeldedaten akzeptiert, sein eigenes Health-Signal und der Zustand seiner Assets laut moni.
- Zwei Bereiche, jeder mit eigenem Baum, Urteil, Ereignissen (`hlth.ao.*`, `hlth.provider.*`) und Bericht (Verfügbarkeit, Fehler, MTTR aus dem Übergangsjournal).
- Alarme über die mitgelieferte Route `hlth-alertmanager` von ntfr an Alertmanager; eine Erholung löst sie auf.
- Was geprüft wird und wie: [docs/md/checks.md](docs/md/checks.md).

## Was hier liegt

| Crate | Was es enthält |
|---|---|
| `hlth-lib` | die Statusfunktionen, die Prüfung und die health+json-Antwort, die Proben, die Adapter, das Halten, die Erlaubnisliste, das Verdichtungsmodell, Provider-Health, das Journal und die Berichte, die Anmelde-Strecke, die Ereignisse, der Agent (Schleife, Peers, Zustand, HTTP-Antworten) |
| `aoex-hlth` | `aoex hlth status` (die Bäume pro Bereich), `check` (die Proben jetzt), `explain` (ein Fehler bis zu seiner Probe verfolgt), `report` (Verfügbarkeit, Fehler, MTTR pro Bereich), `serve` (der Agent, Unit `ao-hlth`) |

> **Substrat · Plattform** · Art Dienst · Oberflächen: CLI (`aoex hlth`), Daemon (`ao-hlth.service`, Port 7899)

## Verwendung

```sh
aoex hlth status
aoex hlth status --scope provider
aoex hlth explain --check ceph:quorum
aoex hlth report --scope provider --window 7d
aoex hlth check --class cheap --component node
aoex hlth serve --once true
```

## Dokumentation

- [checks.md](docs/md/checks.md) — der Vertrag, die Proben, die Adapter, das Halten, das Modell, die Strecke, die Alarme
- [commands.md](docs/md/commands.md) — jedes Kommando
- [configs.md](docs/md/configs.md) — `hlth.yaml`, die Schwellwerte, die Erlaubnisliste
- [orcharhino-health.md](docs/md/orcharhino-health.md) — orcharhino, Satellite, Foreman mit Katello: was geprüft wird, was es braucht, was es nicht tut
- [tests.md](docs/md/tests.md) — die Tests

## Diagramme

- Jedes Bild unten wird von `aoex diag` aus einer Quelle erzeugt, die AO hält — nie von Hand gezeichnet; `aoex diag export --docs` auf dieser Seite zeichnet sie neu, und die Flotten-Prüfung check-doc-diagrams schlägt bei einem veralteten Bild fehl.
- Die Begriffe: Ein DAG (gerichteter azyklischer Graph) hat Pfeile in nur eine Richtung und keinen Pfad, der zurückkommt — eine Karte, eine Bau-Reihenfolge, eine Kette; ein DG (gerichteter Graph) darf einen haben — die Bedürfnisse der Familien, ein Netzwerk, ein Zustandsautomat.

- Als UML-Komponente: was es nutzt, wer es nutzt, die Daemons, die es liefert.

<!-- diag:view uml_component_hlth -->
![UML: hlth — Komponenten](docs/diagrams/types/uml_component_hlth.svg)
