---
kind: design
topic: provider-health
translated_from: {source: md/provider-health.md, sha256: fd31c489b2b5b973902327a896f5b0cc796618b9f298871e6126de1a5bd52040, lang: de}
---

# Provider-Health – Designnotiz

*Warum Health zwei Geltungsbereiche hat und wie Provider-Health gebaut ist. Die Mechanik: [`checks.md`](checks.md#provider-health); die Konfiguration: [`configs.md`](configs.md#providers--provider-health). Die Architektur: das Claude Doc „AO health check architecture“.*

## Die Festlegung

- Health prüft den Zustand der AO-Familie und der Provider und meldet beide getrennt: AO-Health und Provider-Health.

## Die Entscheidungen

| Entscheidung | Warum |
|---|---|
| Zwei Geltungsbereiche in einem Modell, jeder mit eigenem Baum und eigenem Urteil | die Bereitschaft der Plattform und der Betrieb des Bestands handeln an verschiedenen Dingen; eine defekte ServiceNow-Instanz darf den Bestand von AO nicht rot färben, und das Ceph von AO darf sich nicht hinter einem Provider verstecken |
| Der Geltungsbereich ist die Komponente der Prüfung (`provider`, `providers`) | jede bestehende Prüfung, Antwort, jeder Hold und Austausch mit Peers bleibt, wie er ist; eine Prüfung trägt ihren Geltungsbereich überallhin mit |
| Die Provider sind das Register von prvd, keine eigene Liste von hlth | eine Verbindung, die dem Bestand hinzugefügt wird, ist ohne zweite Deklaration ein Provider in Provider-Health; `providers.list` deklariert nur, was keine Verbindung hat oder eine überschreibt |
| Klasse › Unterklasse › Provider aus dem Katalog von prvd | dieselbe Gruppierung wie das Fenster Providers und die Dashboards nach Provider-Klasse |
| Erreichbarkeit und Anmeldung prüft hlth; die eigene Health des Providers und seine Assets werden aus dem Status-Raster von moni gelesen | Erreichen und Anmelden ist die eigene Fähigkeit von AO, mit dem Provider zu arbeiten; die Health-Signale des Providers sind die Messwerte der API-Kollektoren von obsv, und die Assets sind die von moni – Provider-Health fasst sie pro Provider zusammen und führt die Prüfungen von moni nie erneut aus |
| Der API-Kollektor von obsv wird nicht gelinkt | ein Substrat (hlth) hängt nicht von einem Produkt (obsv) ab; seine Messwerte erreichen hlth über das Raster von moni, in das obsv sie schreibt |
| Ein Provider, den AO nicht erreichen oder bei dem es sich nicht anmelden kann, schlägt fehl | moni kann die Assets des Providers über einen anderen Weg beobachten; die Arbeit von AO mit ihm schlägt trotzdem fehl |
| Ein Knoten prüft die Provider (`providers.node`) | ein Provider wird einmal gefragt, nicht einmal pro Knoten; leer = jeder Knoten, und die zusammengeführte Sicht zählt eine Prüfung einmal |
| Getrennte Events pro Geltungsbereich (`hlth.ao.*`, `hlth.provider.*`) | Routen senden jeden Geltungsbereich auf eigenem Weg, ohne nach Labels zu filtern |
| Ein kompaktes Übergangsregister, eine Zeile pro veröffentlichter Änderung | die Berichte (Verfügbarkeit, Ausfälle, MTTR) brauchen die Historie, die der Zustand nicht hält; die veröffentlichten (gehaltenen) Änderungen sind das, was die Alarme gemeldet haben, also stimmen Bericht und Alarme überein |
| Ausfallzeit zählt nur fail | warn ist laut Vertrag beeinträchtigt, aber in Betrieb |

## Nicht gebaut

- Der `describe`-Handshake der eigenen Probe eines externen Providers: `probe` von prvd prüft die Werkzeuge und Verbindungen eines Teils, der Handshake pro Beitrag ist nicht gebaut; Provider-Health nutzt stattdessen den bekannten lesenden Aufruf des Typs.
- Ein Anmeldeaufruf für jeden Verbindungstyp: Typen ohne einen solchen prüfen, dass ihre Secret-Referenzen aufgelöst werden.
