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

Copia EXE, cartelle, ZIP e documentazione in `Tools`, quindi seleziona **Aggiorna catalogo**. Il riconoscimento del nome di un EXE non attesta la sua provenienza. Confronta SHA-256 con una fonte attendibile prima di registrare l'identità. Noah memorizza l'impronta in `Config/*.tool.json` e ricalcola l'hash delle identità dichiarate. Cambiare l'EXE richiede una nuova verifica. Il campo versione, se inserito, è una dichiarazione dell'operatore. Gli ZIP vengono inventariati con limiti sulle voci, sui percorsi e sulla dimensione dichiarata. Noah non li estrae. Il catalogo non scarica o ridistribuisce programmi di terzi.

Noah usa funzioni native Windows per CPU, memoria e spazio sul volume di sistema. I programmi di terzi si avviano separatamente, sotto il controllo del tecnico. Un hash e un pulsante di approvazione non confinano un EXE. Questa versione non offre un runner automatico per EXE, shell, driver, modifiche del sistema, stress test o benchmark. Per un eventuale runner futuro servono isolamento di file e rete, identità verificata del pacchetto e prove sul sistema di destinazione.

Per importare un risultato, copia **solo il report diagnostico** nella cartella `Reports` indicata nella schermata, poi chiedi il programma per nome. Noah invia al provider pochi valori tipizzati. Non invia il contenuto originale, percorsi, numeri di serie, archivi o eseguibili.

| Programma | File pronto per l'importazione | Valori |
| --- | --- | --- |
| Smartmontools | `smartmontools.json`, output JSON di `smartctl` | Stato SMART, temperatura, ore, indicatori NVMe |
| LibreHardwareMonitor | `librehardwaremonitor.csv`, normalizzato come `metrica,valore` | `cpu_temperature_c`, `gpu_temperature_c`, `cpu_frequency_mhz`, `cpu_voltage_v` |
| Sysinternals PsInfo | `sysinternals.txt`, normalizzato come `metrica: valore` | `system_memory_mb`, `uptime_hours` |
| CrystalDiskInfo | `crystaldiskinfo.txt`, esportazione TXT in inglese UTF-8 | `Temperature`, `Power On Hours` |
| CPU-Z | `cpu-z.txt`, esportazione TXT UTF-8 | `Number of cores`, `Number of threads` |
| DiskSpd | `diskspd.csv`, normalizzato come `metrica,valore` | `read_mib_per_second`, `write_mib_per_second`, `mean_latency_ms` |

I report restano locali e vanno rimossi quando non servono più. Noah non normalizza ancora automaticamente i report nativi che richiedono la preparazione manuale sopra indicata. Non importa HTML arbitrario. La cancellazione di un intervento non garantisce la cancellazione fisica su memorie flash. Un percorso utente o il testo inserito direttamente in chat non sono filtri di riservatezza. Non inserire dati personali nella chat.

## Riferimenti dei fornitori

- [Microsoft WebView2 Fixed Version](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution)
- [Smartmontools](https://www.smartmontools.org/), [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor)
- [Sysinternals PsInfo](https://learn.microsoft.com/sysinternals/downloads/psinfo), [CrystalDiskInfo](https://crystalmark.info/en/software/crystaldiskinfo/), [CPU-Z](https://www.cpuid.com/softwares/cpu-z.html), [DiskSpd](https://github.com/microsoft/diskspd)

L'edizione installabile conserva il flusso di installazione con WebView2 offline. Questa prerelease non sostituisce le verifiche di accettazione su Windows 10 e 11 x64 fisici, su NTFS ed exFAT, né il test dei provider con chiavi reali.
