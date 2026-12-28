# Noah Portable Windows x64

## Implementation and acceptance order

1. Select the portable layout before Tauri creates WebView2. Keep the executable, fixed runtime, config and SQLite journal on the removable volume. Verify the installed launch still uses its existing paths. A missing runtime or unwritable drive must stop launch with a visible error.
2. Default to a new intervention per launch. Open an existing intervention explicitly and keep its journal, WebView profile and reports separate. Use the existing journal and provider selection. Collect credentials through a password field and keep them in process memory.
3. Register a separate allowlist in the existing ToolRouter in portable mode. Reject shell, customer file access, writes to the host, elevation and callbacks which transfer local files. Keep the installed tool set unchanged. Verify the portable allowlist and report output before enabling any external execution.
4. Discover programs deterministically. Record identity and reviewed compatibility metadata locally. Only documented report formats may cross the provider boundary, projected to a small allowlist of typed health metrics. Do not execute arbitrary programs or treat a file hash, a confirmation or a timeout as a sandbox.
5. Produce both Windows x64 distributions from the same binary. Ship a pinned official fixed runtime if redistribution and source verification succeed. Verify contents, hashes and startup on clean Windows 10 and Windows 11 hosts where available.

The installed platform router is not a portable privacy boundary. Several read-only Windows tools inspect paths, logs or process details. Tool approvals authorize a requested operation, and therefore do not restrict what a native executable can do once started. Portable mode must use a separate allowlist throughout the process, including startup inspection and IPC.

## Uso su Windows x64

1. Estrai tutta la cartella `Noah-Portable` su un'unità scrivibile. Avvia `Avvia-Noah.exe` con un doppio clic. Lascia il file `noah-portable.marker` accanto all'eseguibile.
2. Scegli il provider e inserisci la sua chiave nella schermata iniziale. La chiave viene tenuta in memoria per questo avvio o fino al cambio del provider. Non è necessario impostare variabili d'ambiente.
3. Chiedi una diagnosi oppure apri **Strumenti diagnostici** per controllare il catalogo, riaprire un intervento o cancellarne uno già chiuso.
4. Esci da Noah prima di scollegare l'unità. La modalità portatile usa il journal SQLite con scritture sincrone e blocco esclusivo. La rimozione durante una scrittura o un guasto del supporto possono comunque causare perdita di dati. Tieni una copia di riserva dell'unità e spazio libero sufficiente per WebView2 e SQLite.

Ogni avvio normale crea un intervento distinto in `Sessions/<UUID>`. Il journal, i dati WebView e `Reports/` sono separati per intervento. Per riaprire un intervento selezionalo esplicitamente. Il riavvio richiesto in quel caso riguarda solo l'app. Le preferenze di modello seguono l'intervento. Il catalogo degli strumenti e le impronte approvate sono condivisi localmente in `Config`. L'esportazione della chat scrive un file nel relativo `Reports`, anziché nella cartella Download del cliente.

Il pacchetto ufficiale contiene il runtime Microsoft WebView2 Fixed Version x64. La fonte e l'hash del CAB sono in `Runtime/SOURCE.txt`. Windows 10 richiede una cartella runtime scrivibile su NTFS e la possibilità di concedere i permessi di lettura previsti da Microsoft. Noah applica quei permessi alla sola cartella del runtime. Su Windows 11 il passaggio non è richiesto. Percorsi UNC o su unità di rete, sistemi a 32 bit e supporti in sola lettura restano fuori ambito. Verifica la compatibilità del supporto USB specifico prima dell'uso su un cliente.

## Aggiungere strumenti e report

Copia EXE, cartelle, ZIP e documentazione in `Tools`, quindi seleziona **Aggiorna catalogo**. Il riconoscimento del nome di un EXE non attesta la sua provenienza. Confronta SHA-256 con una fonte attendibile prima di registrare l'identità. Noah memorizza l'impronta in `Config/*.tool.json` e ricalcola l'hash delle identità dichiarate. Cambiare l'EXE richiede una nuova verifica. Il campo versione, se inserito, è una dichiarazione dell'operatore. Gli ZIP vengono verificati prima dell’estrazione. Apri **Importa ZIP** e conferma per estrarli in una nuova cartella in `Tools/Imported`. Noah limita voci e byte, verifica di nuovo l’impronta e rifiuta i percorsi pericolosi. I file estratti vanno verificati singolarmente. Il catalogo non scarica o ridistribuisce programmi di terzi.

Per importare una dichiarazione già verificata, copia un file `*.tool.json` in
`Config`. Lo schema 1 richiede `id`, `name`, `version`, `sha256` ed
`executable`. Il percorso dell'eseguibile è relativo a `Tools`, usa `/`
come separatore e deve finire in `.exe`. La dichiarazione attesta
l'impronta confrontata dall'operatore e non abilita operazioni arbitrarie.

Noah usa funzioni native Windows per il conteggio di CPU e processi, la memoria e lo spazio sul volume di sistema. I programmi di terzi si avviano separatamente, sotto il controllo del tecnico. Un hash e un pulsante di approvazione non confinano un EXE. Questa versione non offre un runner automatico per EXE, shell, driver, modifiche del sistema, stress test o benchmark. Per un eventuale runner futuro servono isolamento di file e rete, identità verificata del pacchetto e prove sul sistema di destinazione.

Per importare un risultato, copia **solo il report diagnostico** nella cartella `Reports` indicata nella schermata, poi chiedi il programma per nome. Noah invia al provider pochi valori tipizzati. Non invia il contenuto originale, percorsi, numeri di serie, archivi o eseguibili.

| Programma | File pronto per l'importazione | Valori |
| --- | --- | --- |
| Smartmontools | `smartmontools.json`, output JSON di `smartctl` | Stato SMART, temperatura, ore, indicatori NVMe |
| LibreHardwareMonitor | `librehardwaremonitor.csv`, normalizzato come `metrica,valore` | `cpu_temperature_c`, `gpu_temperature_c`, `cpu_frequency_mhz`, `cpu_voltage_v` |
| Sysinternals PsInfo | `sysinternals.txt`, normalizzato come `metrica: valore` | `system_memory_mb`, `uptime_hours` |
| CrystalDiskInfo | `crystaldiskinfo.txt`, esportazione TXT in inglese UTF-8 | `Temperature`, `Power On Hours` |
| CPU-Z | `cpu-z.txt`, esportazione TXT UTF-8 | `Number of cores`, `Number of threads` |
| DiskSpd | `diskspd.csv`, normalizzato come `metrica,valore` | `read_mib_per_second`, `write_mib_per_second`, `mean_latency_ms` |

CrystalDiskInfo riconosce `/CopyExit` e imposta come destinazione
`DiskInfo.txt`. Il tecnico può usare l'esportazione del programma e salvare
una copia in UTF-8 nell'intervento. [Sorgente CrystalDiskInfo](https://github.com/hiyohiyo/CrystalDiskInfo/blob/master/DiskInfo.cpp)

I report restano locali e vanno rimossi quando non servono più. Noah non normalizza ancora automaticamente i report nativi che richiedono la preparazione manuale sopra indicata. Non importa HTML arbitrario. La cancellazione di un intervento non garantisce la cancellazione fisica su memorie flash. Un percorso utente o il testo inserito direttamente in chat non sono filtri di riservatezza. Non inserire dati personali nella chat.

## Riferimenti dei fornitori

- [Microsoft WebView2 Fixed Version](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution)
- [Smartmontools](https://www.smartmontools.org/), [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor)
- [Sysinternals PsInfo](https://learn.microsoft.com/sysinternals/downloads/psinfo), [CrystalDiskInfo](https://crystalmark.info/en/software/crystaldiskinfo/), [CPU-Z](https://www.cpuid.com/softwares/cpu-z.html), [DiskSpd](https://github.com/microsoft/diskspd)

L'edizione installabile conserva il flusso di installazione con WebView2 offline. Questa prerelease non sostituisce le verifiche di accettazione su Windows 10 e 11 x64 fisici, su NTFS ed exFAT, né il test dei provider con chiavi reali.


## Confine dell'automazione esterna

La modalità portatile rileva all'avvio i nomi degli EXE. La ricerca tramite
`external_tool_results` restituisce solo lo stato del programma richiesto
e le metriche consentite nell'intervento. Il contenuto delle anteprime
TXT e Markdown in **Strumenti diagnostici** resta nell'interfaccia locale.

L'approvazione nel catalogo memorizza l'identità di un file. Il router
portatile espone raccolta nativa e importazione di metriche, senza capacità
di avviare EXE, script o shell. Con gli strumenti attuali, tutti e sei
i programmi di terzi restano manuali. I driver, i dischi fisici e i sensori
del cliente non diventano disponibili automaticamente in un guest.

Windows Sandbox è stato valutato per una singola operazione in sola
lettura. Le cartelle mappate, la rete, gli appunti e il ciclo di vita del
guest richiedono una verifica con il client Windows appropriato. Il runner
Windows Server della build può verificare il confine dei file di Noah,
ma non qualifica Windows Sandbox su una macchina cliente. Token limitati,
Job Object, hash e firme da soli non confinano le letture sul filesystem
host. [Configurazione Windows Sandbox](https://learn.microsoft.com/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-configure-using-wsb-file)

## Prova separata per Windows Sandbox

Su una macchina di laboratorio con Windows Sandbox già disponibile, esegui
`scripts/test-windows-sandbox-boundary.ps1`. Apri il file `Probe.wsb`
generato, attendi il risultato, chiudi il guest e ripeti lo script con
`-Verify` e la directory indicata. La prova usa esclusivamente file
sintetici, controlla il guest e un processo figlio e verifica che le copie
sul sistema host siano intatte. La configurazione mappa solo un input in
lettura e un output dedicato. Rete e reindirizzamenti sono disabilitati.

Il generatore, la sintassi dello script guest e il verificatore sono stati
provati con un risultato simulato. Il passaggio nel guest richiede ancora
un Windows client. Questo script non esegue utility diagnostiche di terzi,
non abilita Windows Sandbox e non autorizza il runner in Noah.
[Script di collaudo](https://github.com/Rickotta/noah-for-tinkerers/blob/openai-integration/scripts/test-windows-sandbox-boundary.ps1)

## Collaudo ancora necessario

- Windows 10 x64 su USB NTFS, con e senza WebView2 Evergreen già presente.
  Controllare l'ACL della copia Fixed Version e l'assenza di installazioni
  permanenti del runtime.
- Windows 11 x64 su USB NTFS ed exFAT, con cambio di lettera dell'unità,
  nome della cartella Unicode e avvio da Esplora file.
- Con una copia sacrificabile, provare spazio esaurito, rimozione durante
  una scrittura e riapertura di interventi separati. Verificare che un
  errore non sostituisca il journal.
- Su una macchina di collaudo, importare report autentici dei programmi
  necessari, ripetere una diagnosi con Nano e Flash e provare anche
  installazione, avvio e disinstallazione del pacchetto NSIS.

## Verifiche della build `11215d8ae42f`

- Compilazione MSVC Windows x64, packaging NSIS e pubblicazione dei due file
  completati. Il runner GitHub con Windows Server 2025 ha estratto lo ZIP
  in un percorso con spazi e Unicode, avviato la finestra, creato il journal
  accanto all'app e caricato il processo WebView2 dalla cartella Fixed Version.
  [Log Windows](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52148280109)
- Il download dei due file ha superato la verifica SHA-256. Lo ZIP contiene
  WebView2 Fixed Version x64 `159.0.4402.72`, occupa circa 1 GB dopo
  l'estrazione e non contiene dati di collaudo. Il pacchetto NSIS contiene
  il runtime WebView2 offline. Gli eseguibili sono x64 e condividono il
  commit completo. I tre byte diversi tra i binari sono il marcatore Tauri
  del tipo di pacchetto.
- I quattro test Rust del modulo portatile sono passati. La suite Rust
  completa ha riportato 271 test superati e due fallimenti preesistenti
  nei playbook (`test_builtin_playbooks_not_stale` e
  `test_reload_picks_up_new_playbooks`). Sono passati 50 test frontend,
  il controllo TypeScript e la build frontend.
- I provider sono stati verificati con mock. Le prove su un supporto
  fisico e sui sistemi client Windows 10 e 11 restano quelle indicate
  nella lista di collaudo.

[ZIP portatile](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-11215d8ae42f/Noah-Portable-Windows-x64.zip) ·
[Installer](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-11215d8ae42f/Noah-Trial-Windows-x64-setup.exe) ·
[Checksum SHA-256](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-11215d8ae42f/SHA256SUMS.txt)

## Verifiche della build `a958106885b8`

- Su Windows Server 2025 x64 sono passati tutti e sette i test nativi
  del catalogo. Con file sintetici, Noah ha rifiutato junction, hard link,
  stream NTFS alternativi e voci ZIP pericolose. Ha invalidato l'impronta
  di un EXE sostituito e ha proiettato i report senza includere i dati
  riservati inseriti nei file di prova.
  [Log Windows](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52241298814)
- Compilazione MSVC, pacchetto NSIS con WebView2 offline e ZIP con
  WebView2 Fixed Version completati. Il runner Windows ha avviato lo ZIP
  estratto in un percorso con spazi e Unicode, ha creato il journal
  portatile e ha caricato WebView2 dalla directory del pacchetto.
- I due file scaricati dal fork corrispondono ai checksum SHA-256
  pubblicati. Entrambi gli eseguibili sono x64 e contengono il commit
  `a958106885b86bff1a86deda1cc8ead90cd1a6f6`. L'installer contiene il
  programma di installazione offline di WebView2 e lo ZIP contiene il
  runtime Fixed Version `159.0.4402.72` e directory dati vuote.
- La suite Rust su Linux ha riportato 274 test superati e due fallimenti
  preesistenti nei playbook (`test_builtin_playbooks_not_stale` e
  `test_reload_picks_up_new_playbooks`). Tutti e sei i test del catalogo
  portatile su Linux sono passati. Sono passati anche 26 test frontend
  mirati, il controllo TypeScript, la build frontend e il controllo del
  codice e dei test per il target Windows x64 GNU.
- I test dei provider usano server simulati. Il collaudo di Windows Sandbox
  con un processo figlio, il test su USB fisica con Windows 10 e 11
  e la prova con le API reali di Mistral Nano e Flash restano aperti.

[ZIP portatile](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-a958106885b8/Noah-Portable-Windows-x64.zip) ·
[Installer offline](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-a958106885b8/Noah-Trial-Windows-x64-setup.exe) ·
[Checksum SHA-256](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-a958106885b8/SHA256SUMS.txt)

## Runner LPAC in collaudo

Il ramo contiene `external_tool_run`, con un profilo limitato al conteggio
di core e thread tramite CPU-Z x64. La registrazione dello strumento in
chat richiede l'impronta di una build effettivamente qualificata. Il
catalogo già esistente fornisce il percorso e l'impronta dichiarata.
Prima di ogni avvio Noah richiede una conferma separata e verifica i
byte da copiare. Gli argomenti sono fissi.

Il runner usa un AppContainer senza capacità, opt-out dalle autorizzazioni
comuni degli AppContainer, processo inizialmente sospeso e Job Object con
un solo processo. Controlla l'identità del token prima dell'avvio e usa
un ambiente esplicito senza chiavi API. Una cartella temporanea su NTFS
ospita l'eseguibile e un solo file di output scrivibile. Il parser locale
estrae le sole metriche ammesse. Il codice non tenta un nuovo avvio con
più privilegi quando l'isolamento fallisce.

CrystalDiskInfo dichiara `RequireAdministrator` nel progetto ufficiale.
La build ufficiale CPU-Z 3.02.1 provata in laboratorio dichiara
`highestAvailable`. Questi manifest non dimostrano accesso a SMART o ai
sensori sotto AppContainer. Gli altri adattatori restano nel flusso di
importazione dei report. [Progetto CrystalDiskInfo](https://github.com/hiyohiyo/CrystalDiskInfo/blob/master/DiskInfo.vcxproj)

### Riprodurre il collaudo

Su un Windows 10 o 11 x64 di laboratorio, apri PowerShell da un checkout
di `openai-integration`. Installa le dipendenze frontend e genera gli asset
con `pnpm --filter @noah/desktop exec vite build`. Servono Rust MSVC,
Visual Studio Build Tools e Windows SDK. Passa allo script il file
portatile ufficiale `cpuz_x64.exe`, estratto senza installarlo.

```powershell
.\scripts\test-portable-runner.ps1 -CpuZExecutable 'D:\Tools\CPU-Z\cpuz_x64.exe'
```

Il probe crea foto, video, documenti, archivi ed email sintetici. Verifica
lettura, scrittura, cancellazione, connessione loopback, avvio di figli e
mancata eredità di una credenziale sintetica. Prova anche timeout e
annullamento. I test della chat usano risposte simulate di Mistral Nano e
Flash. Lo script non usa chiavi API, non installa CPU-Z e non modifica il
programma di terzi. [Script di collaudo](https://github.com/Rickotta/noah-for-tinkerers/blob/openai-integration/scripts/test-portable-runner.ps1)

### Esito sul runner Windows Server 2025 x64

- I sette test nativi di catalogo e protezione dei percorsi sono passati.
  Il processo sintetico LPAC è terminato con `0xC0000142` durante
  l'inizializzazione, prima di eseguire le verifiche di privacy.
- Il pacchetto ufficiale CPU-Z 3.02.1 corrispondeva al checksum dell'archivio
  e l'eseguibile aveva una firma Authenticode valida. Nel tentativo
  indipendente con lo stesso confinamento, `CreateProcessW` ha restituito
  `623` (`ERROR_ILLEGAL_DLL_RELOCATION`). Non è stato acquisito un report.
- Sono passati il controllo incrociato Windows x64, 14 test frontend mirati
  e il test simulato della chat con Nano e Flash. Restano aperti il collaudo
  del processo confinato su Windows client, l'esecuzione di una utility con
  acquisizione del report e la prova dalla chiavetta con API reali.

Il runner resta disabilitato nelle build distribuite. L'ultimo ZIP pubblico
rimane quello del commit `a958106885b8`.
[Log di qualificazione Windows](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52284242807)
