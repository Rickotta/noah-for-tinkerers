# Roadmap Noah AI per Windows

Il fork usa `openai-integration` e la stessa applicazione Rust, Tauri e
React per installer e USB. Le prove automatizzate usano fixture e server
locali. Le prove con provider reali richiedono autorizzazione esplicita.

| Fase | Dipendenze | Criteri di accettazione |
| --- | --- | --- |
| P0 Stabilizzazione | Baseline del fork | Suite Rust riproducibile, regressioni dei playbook corrette, test frontend e provider simulati, build Windows con verifica UAC e avvio portatile. |
| P1 Evidenze | P0 | Report e stream con misure ripetute, unità e provenienza conservati localmente. La chat riceve estratti paginati e minimizzati. I risultati incompleti sono espliciti. |
| P2 Strumenti | P1 | Catalogo dinamico, profili documentati con attivazione esplicita, job Windows consultabili e annullabili. Una GUI aperta lascia disponibile la chat. |
| P3 Diagnostica | P1, P2 | Letture Windows portatili selezionate, diagnosi motivata dalle evidenze, riparazione solo dopo approvazione e verifica separata. |
| P4 Consumi | P3 | Budget di chiamate, token e iterazioni per intervento, risultati riutilizzati e misure locali. L'accuratezza è misurata sulle fixture con risultati attesi. |
| P5 Valutazione UI Automation | P2, P3 | Valutazione per utility prive di CLI o report. Ogni eventuale prova è legata a una finestra e a controlli semantici, con conferma delle modifiche. |
| P6 Accettazione | P0–P5 | Fixture Windows e collaudo delle versioni effettive di CrystalDiskInfo, CPU-Z, HWiNFO e smartmontools. Prove Windows 10/11, USB reale, UAC, annullamento, riparazione reversibile e provider reali autorizzati. Pubblicazione dopo i controlli pertinenti. |

## Baseline iniziale

Sul commit `1f8e6e9` i test `test_reload_picks_up_new_playbooks` e
`test_builtin_playbooks_not_stale` fallivano su Linux. Il primo confrontava
un catalogo macOS con il reload per l'host Linux. Il secondo faceva
dipendere la suite dalla data corrente. La manutenzione editoriale resta
separata dai test riproducibili e conserva le date di revisione effettive.

La [prerelease precedente](https://github.com/Rickotta/noah-for-tinkerers/releases/tag/windows-trial-80de16f97823)
resta disponibile durante lo sviluppo.

Per elencare i playbook da rivedere senza cambiare i metadati editoriali:

```sh
cargo test --locked -p noah-desktop --lib report_overdue_playbook_reviews -- --ignored --nocapture
```


## Avanzamento verificabile

- P0 `0812a2c`. Suite Rust e frontend passate su Linux. La [CI Windows P0](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52386644459) ha compilato l'app, eseguito le fixture e creato installer e ZIP portatile.
- P1 `f4899c2`. La suite Rust locale include fixture dei cinque formati, duplicati JSON, dispositivi, timestamp, limiti e minimizzazione. La [CI Windows P1](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52393591536) ha verificato anche il lettore delle acquisizioni e la creazione dei due pacchetti.

- P2 `c2d9ebd`. La CI ha eseguito le fixture native del catalogo, dei job
  e delle credenziali su Windows. Una prima esecuzione aveva rilevato
  un test ancora legato al vecchio ingresso sincrono.
  [CI Windows P2](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52395820055)
- P3 `4fd1745`. Compilazione incrociata Windows x64 GNU con test
  compilati, suite Rust locale e 88 test frontend passati. La
  riparazione dello spooler su un PC di laboratorio resta da collaudare.
- P4 `d4d2f77`. Suite Rust locale con SQLite, fixture SMART e Wiremock.
  Il test HTTP verifica una sola chiamata inviata quando il limite
  blocca il retry. Le prove con provider reali restano aperte.

## Uso degli strumenti in chat

Copia il programma in `Tools`. Aggiungi la documentazione CLI TXT o
Markdown nella sua cartella se vuoi preparare il profilo dalla chat.
Chiedi a Noah una bozza con le opzioni documentate e poi l'attivazione.
Noah mostra il profilo da approvare, lo lega all'hash dell'eseguibile e
richiede conferma per ogni esecuzione. Per opzioni con valori o privilegi
specifici, prepara un profilo locale verificando la documentazione del
programma.

L'avvio restituisce un ID di lavoro. Puoi continuare in chat o chiedere
lo stato o l'annullamento. I report originali rimangono nella cartella
dell'intervento. I riferimenti nelle risposte indicano acquisizione,
sorgente e campo o riga. I numeri dei dispositivi valgono all'interno
della singola sorgente. Le misure sconosciute con unità riconosciute
usano identificativi numerici e i nomi originali rimangono nei file locali.
La presenza di un report, da sola, non dimostra l'esito della diagnosi.


## Budget diagnostico

Configura `diagnostic-budget.json` in `Config` per l'edizione USB o nella
directory dati di Noah per l'edizione installata. I valori predefiniti
per sessione sono:

```json
{"calls":64,"tokens":300000,"iterations":40}
```

Il budget include tentativi HTTP, autocorrezioni e compressioni del
contesto. SQLite conserva il consumo dopo ogni turno e riepilogo. Noah
prenota una stima per il prossimo invio e la sostituisce con i token del
provider quando disponibili. La tokenizzazione del provider può differire
dalla stima locale. Un fallimento senza ricevuta conserva la prenotazione.
Il costo rimane una stima separata basata sul consumo restituito.
Nessun cambio automatico di provider o modello.


## P5 · Valutazione di Windows UI Automation

CrystalDiskInfo e smartmontools dispongono di percorsi documentati per
produrre report. Le versioni effettive di CPU-Z e HWiNFO vanno verificate
rispetto alle opzioni di esportazione e alle rispettive licenze. La UI
Automation resta una valutazione per singole versioni prive di un
percorso via CLI o file. Questo incremento usa la raccolta dei report
e il runner nativo già presenti. [CrystalDiskInfo](https://github.com/hiyohiyo/crystaldiskinfo) · [smartmontools](https://github.com/smartmontools/smartmontools/blob/main/doc/INSTALL.md)

Un eventuale adattatore UIA deve partire dall'handle della finestra
avviata dal runner, verificare che il PID appartenga al suo Job Object
e usare `AutomationId`, tipo di controllo e pattern semantici. Una
finestra ambigua o un controllo assente fa terminare l'operazione.
`InvokePattern` o altri pattern con effetti sullo stato richiedono
conferma. I prompt UAC rimangono in gestione a Windows.
[Elementi UI Automation](https://learn.microsoft.com/en-us/dotnet/framework/ui-automation/obtaining-ui-automation-elements) · [Pattern di controllo](https://learn.microsoft.com/en-us/dotnet/framework/ui-automation/ui-automation-control-patterns-overview)

## P6 · Collaudo su PC Windows

Scarica il candidato dalla sezione **Artifacts** del run Windows
associato al commit. Confronta gli hash di entrambi i file con
`SHA256SUMS.txt` e controlla il commit in Impostazioni. Usa PC o VM
Windows 10 e 11 x64 di laboratorio e dati sintetici.

| Prova | Evidenza da registrare |
| --- | --- |
| Installer offline | Installazione su Windows pulito con rete scollegata, avvio senza runtime WebView2 preinstallato e commit corrispondente. |
| USB | Avvio con doppio clic dallo ZIP estratto su USB scrivibile, percorso con spazi e Unicode, lettera cambiata e due interventi distinti. Su Windows 10 prova prima NTFS con i permessi richiesti da WebView2. |
| CrystalDiskInfo | Versione e hash dell'EXE. Prova `/CopyExit` con `DiskInfo.txt` come report, verificando l'eventuale richiesta UAC e la freschezza del file. Confronta una misura con il report locale. |
| CPU-Z e HWiNFO | Versione e licenza. Usa solo modalità di esportazione previste dalla versione in prova. Registra se Noah cattura il report e raccoglie valori corretti. Se una capacità manca, annota il limite del programma. |
| smartmontools | Versione e dispositivo sintetico o di laboratorio. Usa lettura SMART con JSON secondo il manuale del binario. Confronta esito, temperatura e i bit di allarme dal file locale. |
| GUI e CLI | Lascia una GUI in esecuzione e continua a usare la chat. Prova stato, annullamento, processi figli, ripetizione del job dopo la chiusura e raccolta di stdout, stderr e report. |
| UAC | Usa `scripts/test-diagnostic-uac.ps1` da account standard. Esegui una prova accettando il prompt e una con `-ExpectDenial` rifiutandolo. |
| Riparazione | Su un PC di laboratorio con coda vuota leggi lo stato dello spooler, rifiuta la prima conferma e verifica lo stato invariato. Ripeti con consenso. Verifica lo stato con una seconda lettura e prova una stampa di test. Ripristina lo stato del servizio iniziale. |
| Privacy | Inserisci marcatori sintetici nei report e nelle variabili di prova. Verifica esclusione dal payload, annullamento dei figli e approvazione rinnovata dopo la sostituzione di un EXE. Le utility native hanno i permessi del loro account. |
| Provider | Con autorizzazione esplicita, assegna un budget ridotto. Prova Nano e Flash e almeno un flusso equivalente su OpenAI, DeepSeek e Claude. Registra modello, argomenti, conferma, risultato e token dichiarati dal provider. |

Le fixture di CI non sostituiscono le prove USB, UAC interattivo,
utility di terzi e API reali. Il candidato è un artefatto GitHub
Actions. La prerelease richiede l'esito positivo delle prove pertinenti.
