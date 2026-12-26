---
kind: guide
topic: orcharhino-health
translated_from: {source: md/orcharhino-health.md, sha256: 0b22b7f5e8a52d27c28deee5ad15e028d57f2d84a3209138cc2347e822ef1909, lang: de}
---

# Gesundheit von orcharhino

*Laufende, nur lesende Gesundheitsprüfung von orcharhino-Servern und ihren Smart Proxies (Capsules) durch die Gesundheitsfamilie `hlth` von AO und deren Monitoring in moni und obsv. Dieselben Prüfungen dienen Red Hat Satellite und Foreman mit Katello: Alle drei beantworten eine API. Der Prüfkatalog: [`checks.md`](checks.md#orcharhino-satellite-foreman-with-katello).*

## Was es liefert

- Ein Urteil je orcharhino: „orcharhino <name>“ pass, warn oder fail, mit der Prüfung, die es entschied.
- Darunter der Server und jeder Smart Proxy, jeder mit eigenem Urteil; das Problem eines Proxys trägt seinen Grund hinauf zum Server und zum orcharhino.
- `aoex hlth status --scope provider` zeigt den Baum; `aoex hlth explain --scope provider` geht vom Urteil hinab zur Prüfung, zur Anfrage, die sie stellte, und zum Wortlaut der Antwort.
- Jede Änderung einer Prüfung ist ein Ereignis `hlth.provider.check.fail|warn|pass` an Alertmanager über ntfr (Labels `provider`, `class`, `check`).
- Das Fenster Health der GUI zeigt den Abschnitt zur Gesundheit der Provider; Dashboards › Reporting den Verfügbarkeitsbericht je Provider.
- Das Paket `orcharhino` von moni hält die Messwerte über die Zeit (der API-Collector von obsv, Spezifikation `cm/orcharhino`), mit Standard-Schwellwerten.

## Was geprüft wird

- Der Server antwortet: der Status von Foreman, seine Datenbank und sein Cache.
- Die Katello-Dienste: Candlepin (und seine Authentifizierung und Ereignisse), foreman-tasks, der Katello-Event-Daemon, der Katello-Agent, wo installiert, Pulp 3 und die Content-App von Pulp.
- Pulp: Worker online, Content-Apps online, seine Datenbank und Redis verbunden, Speicher frei.
- Candlepin: antwortet und läuft im normalen Modus (nicht suspendiert).
- Tasks: pausierte Tasks, Tasks, die länger als 6 Stunden laufen, Tasks, die in den letzten 24 Stunden mit Fehler endeten, und darunter Repository-Sync, Publish und Promote von Content Views sowie Capsule-Sync.
- Subscription-Manifeste: Tage, bis die Manifest-Subscriptions jeder Organisation enden; eine Organisation ohne Manifest ist eine Warnung (nehmen Sie sie in die Allow-List auf, wo keines gewünscht ist).
- Zertifikate: das TLS-Zertifikat des Servers und jedes Smart Proxys, Tage bis zum Ablauf und ob seine Kette gegen die angegebene CA verifiziert.
- Smart Proxies: erreichbar, ihre Features und für jede Capsule ihr letzter Content-Sync (fehlgeschlagen, zu alt, nie); ein Proxy, der keinen Content spiegelt (der eigene des Servers), hat keinen Sync zu prüfen.
- Jeder Schwellwert ist eine Einstellung des Bestands (`hlth.foreman.*`, `hlth.certificate.*`, `hlth.disk.*`).

## Was es braucht

- AO mit der Familie `hlth` auf einem Knoten, der den orcharhino-Server und seine Smart Proxies über HTTPS erreicht (443 für den Server; die URLs der Proxies, meist 9090 oder 443).
- Eine Verbindung vom Typ `katello` in `$AO_HOME/config/connections/katello/<name>.yaml`:

```yaml
url: https://orcharhino.example.com
flavour: orcharhino
user: ao-health
password_file: /etc/ao/secrets/orcharhino-ao-health.pw   # 0600; or password_env / password_ref (safe://, vault:, credential:)
ca_file: /etc/pki/katello/certs/katello-server-ca.crt    # the server's CA
organizations: [ACME]                                    # empty = every organization
```

- Ein nur lesender orcharhino-Benutzer `ao-health` (lokal oder LDAP), mit einem Passwort oder einem Personal Access Token, und eine Rolle nur mit diesen View-Berechtigungen:
  - `view_smart_proxies` (Smart proxy)
  - `view_foreman_tasks` (ForemanTasks::Task)
  - `view_organizations` (Organization)
  - `view_subscriptions` (Katello::Subscription)
  - `view_capsule_content` (SmartProxy, Katello capsule content)
- Der Benutzer ist den zu prüfenden Organisationen und Standorten zugewiesen.
- Die fünf Berechtigungen gibt es unter diesen Namen in Foreman 5.0.1 / Katello 5.0.1; der Live-Nachweis lief mit einem Benutzer, der auch die Rolle Viewer hatte, daher ist diese minimale Rolle allein noch nachzuweisen.
- `/api/ping`, `/pulp/api/v3/status/` und `/rhsm/status` antworten ohne jede Berechtigung.
- Das Secret wird nur referenziert: Es wird für den Aufruf in den Speicher gelesen, an fndn-http übergeben (der eine HTTP-Weg der Flotte, im Prozess) und nie in eine Prüfung, ein Log, ein Ereignis oder einen Bericht geschrieben.

## Was es nicht tut

- Es ändert nie etwas: Jede Anfrage ist ein GET; es startet keinen Sync, setzt keinen Task fort und bricht keinen ab, aktualisiert keinen Proxy, importiert kein Manifest.
- Es meldet sich nicht per SSH an den Servern oder Proxies an und liest dort keine Dateien; Platte und Speicher der Hosts werden nicht geprüft (nur der freie Speicher von Pulp, wie Pulp ihn meldet).
- Es prüft nicht die verwalteten Hosts (ihre Errata, ihren Konfigurationsstatus): Das ist das Host-Monitoring von moni und das Patch-Management von iclm.
- Es repariert nicht: Die Erklärung nennt die Prüfung und die Antwort; der Betreiber handelt in orcharhino.
- Es überwacht nicht die Dienste von Satellite/orcharhino auf dem Host (systemd-Units, PostgreSQL): Das ist der eigene `foreman-maintain health check` des Produkts.

## Der Stand des Nachweises

- Live nachgewiesen gegen einen Server mit Foreman 5.0.1 + Katello 5.0.1 (pulpcore 3.105) mit einem nur lesenden Benutzer: jede Serverprüfung (Status, Ping, Pulp, Candlepin, Tasks, Manifest), die Liste der Smart Proxies, die Features eines Proxys und der nicht zutreffende Capsule-Sync des eigenen Proxys des Servers; die echten Antworten sind die Fixtures `live/`.
- Nur gegen aufgezeichnete Antworten nachgewiesen: der Sync-Status einer spiegelnden Capsule (fehlgeschlagen, zu alt, laufend), das Wort `FAIL` eines Katello-Dienstes, ein suspendiertes Candlepin, pausierte und lange laufende Tasks — das Lab hatte nichts davon.
- Auch für Foreman 3.x / Katello 4.x geschrieben (orcharhino 6.x, Satellite 6.13 und später): dieselbe API und dieselben Felder; die aufgezeichneten Antworten in dieser Form testen jede Prüfung in beide Richtungen.
- Noch wurde kein orcharhino erreicht: Der Testsatz von ATIX soll die Prüfungen an orcharhino selbst nachweisen.
