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
