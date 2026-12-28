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
