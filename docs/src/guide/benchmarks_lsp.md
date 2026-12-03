### Measurement setup

- **arity**: `arity 0.32.0`
- **languageserver**: `languageserver 0.3.20; R 4.6.1; lintr 3.4.0`
- **ark**: `Ark 0.1.252; R version 4.6.1 (2026-06-24)`

<details>
<summary>Measurement details</summary>

- **Generated**: 2026-12-03T19:34:00.586007+00:00
- **Host**: Linux/x86_64, AMD Ryzen 9 7900 12-Core Processor
- **Corpus**: tidyr v1.3.2 at `bfdfc359b90b5f1432eb9de21cd03d9c11893137`
- **Open buffers**: 5 files, 82999 bytes including benchmark bindings
- **Workload**: 3 fresh processes per server, 1000 edits per process
- **Warm requests**: 2 warmups and 20 measured rounds per target per process
- **Settling**: 5 seconds below 5% of one CPU core, sampled every 0.15 seconds

Opened files: `R/pivot-wide.R`, `R/separate-wider.R`, `R/pivot-long.R`, `R/import-standalone-types-check.R`, `R/chop.R`.

</details>

### Startup and workload

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">{"kind":"timing","points":[{"detail":"Median across fresh processes","document":"Initialize","tool":"arity","value":2.3609999999999998},{"detail":"Median across fresh processes","document":"Initialize","tool":"languageserver","value":888.993},{"detail":"Median across fresh processes","document":"Initialize","tool":"ark","value":591.5010000000001},{"detail":"Median across fresh processes","document":"Workspace ready","tool":"arity","value":152.429},{"detail":"Median across fresh processes","document":"Workspace ready","tool":"languageserver","value":5049.066},{"detail":"Median across fresh processes","document":"Workspace ready","tool":"ark","value":608.694},{"detail":"Median across fresh processes","document":"Open files ready","tool":"arity","value":185.42},{"detail":"Median across fresh processes","document":"Open files ready","tool":"languageserver","value":2508.477},{"detail":"Median across fresh processes","document":"Open files ready","tool":"ark","value":98.967},{"detail":"Median across fresh processes","document":"Edit workload","tool":"arity","value":10004.789},{"detail":"Median across fresh processes","document":"Edit workload","tool":"languageserver","value":38019.072},{"detail":"Median across fresh processes","document":"Edit workload","tool":"ark","value":4358.150000000001}],"value_title":"Median elapsed time (ms)"}</script>
<figcaption>Median elapsed time (ms) on a logarithmic scale. Hover a point for measurements and sample details.</figcaption>
</figure>
<details class="bench-table"><summary>Data table</summary>
<table>
<thead><tr><th>Measurement</th><th>Server</th><th>Median elapsed time (ms)</th><th>Details</th></tr></thead>
<tbody>
<tr><td>Initialize</td><td>arity</td><td>2.361</td><td>Median across fresh processes</td></tr>
<tr><td>Initialize</td><td>languageserver</td><td>888.993</td><td>Median across fresh processes</td></tr>
<tr><td>Initialize</td><td>ark</td><td>591.501</td><td>Median across fresh processes</td></tr>
<tr><td>Workspace ready</td><td>arity</td><td>152.429</td><td>Median across fresh processes</td></tr>
<tr><td>Workspace ready</td><td>languageserver</td><td>5049.066</td><td>Median across fresh processes</td></tr>
<tr><td>Workspace ready</td><td>ark</td><td>608.694</td><td>Median across fresh processes</td></tr>
<tr><td>Open files ready</td><td>arity</td><td>185.420</td><td>Median across fresh processes</td></tr>
<tr><td>Open files ready</td><td>languageserver</td><td>2508.477</td><td>Median across fresh processes</td></tr>
<tr><td>Open files ready</td><td>ark</td><td>98.967</td><td>Median across fresh processes</td></tr>
<tr><td>Edit workload</td><td>arity</td><td>10004.789</td><td>Median across fresh processes</td></tr>
<tr><td>Edit workload</td><td>languageserver</td><td>38019.072</td><td>Median across fresh processes</td></tr>
<tr><td>Edit workload</td><td>ark</td><td>4358.150</td><td>Median across fresh processes</td></tr>
</tbody>
</table>
</details>
</div>

### Request latency

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">{"kind":"timing","points":[{"detail":"p95: 0.985 ms; samples: 180; empty: 0; returned items: 66–120; result bytes: 14064–25473; stale responses: 0","document":"Document symbols","tool":"arity","value":0.646},{"detail":"p95: 0.710 ms; samples: 180; empty: 0; returned items: 6–17; result bytes: 1217–3477; stale responses: 0","document":"Document symbols","tool":"languageserver","value":0.55},{"detail":"p95: 0.580 ms; samples: 180; empty: 0; returned items: 6–18; result bytes: 2031–5186; stale responses: 0","document":"Document symbols","tool":"ark","value":0.425},{"detail":"p95: 0.339 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 224–224; stale responses: 0","document":"Hover","tool":"arity","value":0.243},{"detail":"p95: 6.373 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 1880–1880; stale responses: 0","document":"Hover","tool":"languageserver","value":4.963},{"detail":"p95: 13.947 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 1675–1675; stale responses: 0","document":"Hover","tool":"ark","value":11.782},{"detail":"p95: 0.098 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 166–166; stale responses: 0","document":"Go to definition","tool":"arity","value":0.078},{"detail":"p95: 1.363 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 166–166; stale responses: 0","document":"Go to definition","tool":"languageserver","value":1.044},{"detail":"p95: 0.152 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 274–274; stale responses: 0","document":"Go to definition","tool":"ark","value":0.11},{"detail":"p95: 0.115 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 335–335; stale responses: 0","document":"Find references","tool":"arity","value":0.077},{"detail":"p95: 3.706 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 335–335; stale responses: 0","document":"Find references","tool":"languageserver","value":2.716},{"detail":"p95: 0.223 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 335–335; stale responses: 0","document":"Find references","tool":"ark","value":0.187},{"detail":"p95: 0.098 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 317–317; stale responses: 0","document":"Rename","tool":"arity","value":0.076},{"detail":"p95: 3.482 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 317–317; stale responses: 0","document":"Rename","tool":"languageserver","value":2.827},{"detail":"p95: 0.221 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 317–317; stale responses: 0","document":"Rename","tool":"ark","value":0.195},{"detail":"p95: 0.121 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 341–341; stale responses: 0","document":"Completion","tool":"arity","value":0.102},{"detail":"p95: 6.171 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 500–500; stale responses: 0","document":"Completion","tool":"languageserver","value":5.256},{"detail":"p95: 32.242 ms; samples: 60; empty: 0; returned items: 2607–2607; result bytes: 711090–711090; stale responses: 0","document":"Completion","tool":"ark","value":25.979},{"detail":"p95: 10.984 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 448–448; stale responses: 0","document":"Signature help","tool":"arity","value":5.879},{"detail":"p95: 10.047 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 229–229; stale responses: 0","document":"Signature help","tool":"languageserver","value":6.951},{"detail":"p95: 25.605 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 459–459; stale responses: 0","document":"Signature help","tool":"ark","value":10.791},{"detail":"p95: 0.240 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 650–650; stale responses: 0","document":"Workspace symbols","tool":"arity","value":0.114},{"detail":"p95: 8.441 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 647–647; stale responses: 0","document":"Workspace symbols","tool":"languageserver","value":4.513},{"detail":"p95: 0.171 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 650–650; stale responses: 0","document":"Workspace symbols","tool":"ark","value":0.111},{"detail":"p95: 2.368 ms; samples: 60; empty: 0; returned items: 98–98; result bytes: 3237–3237; stale responses: 0","document":"Folding ranges","tool":"arity","value":0.98},{"detail":"p95: 0.680 ms; samples: 60; empty: 0; returned items: 96–96; result bytes: 4613–4613; stale responses: 0","document":"Folding ranges","tool":"languageserver","value":0.528},{"detail":"p95: 40.192 ms; samples: 60; empty: 0; returned items: 93–93; result bytes: 6380–6380; stale responses: 0","document":"Folding ranges","tool":"ark","value":38.639},{"detail":"p95: 2.498 ms; samples: 60; empty: 0; returned items: 68–68; result bytes: 12484–12484; stale responses: 0","document":"Project references","tool":"arity","value":1.574},{"detail":"p95: 2.894 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 168–168; stale responses: 0","document":"Project references","tool":"languageserver","value":2.35},{"detail":"p95: 2.604 ms; samples: 60; empty: 0; returned items: 65–65; result bytes: 11996–11996; stale responses: 0","document":"Project references","tool":"ark","value":2.278},{"detail":"p95: 11.558 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 166–166; stale responses: 0","document":"Edit to definition","tool":"arity","value":9.475},{"detail":"p95: 61.481 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 166–166; stale responses: 54","document":"Edit to definition","tool":"languageserver","value":32.359},{"detail":"p95: 6.046 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 274–274; stale responses: 0","document":"Edit to definition","tool":"ark","value":4.016}],"value_title":"Median latency (ms)"}</script>
<figcaption>Median latency (ms) on a logarithmic scale. Hover a point for measurements and sample details.</figcaption>
</figure>
<details class="bench-table"><summary>Data table</summary>
<table>
<thead><tr><th>Measurement</th><th>Server</th><th>Median latency (ms)</th><th>Details</th></tr></thead>
<tbody>
<tr><td>Document symbols</td><td>arity</td><td>0.646</td><td>p95: 0.985 ms; samples: 180; empty: 0; returned items: 66–120; result bytes: 14064–25473; stale responses: 0</td></tr>
<tr><td>Document symbols</td><td>languageserver</td><td>0.550</td><td>p95: 0.710 ms; samples: 180; empty: 0; returned items: 6–17; result bytes: 1217–3477; stale responses: 0</td></tr>
<tr><td>Document symbols</td><td>ark</td><td>0.425</td><td>p95: 0.580 ms; samples: 180; empty: 0; returned items: 6–18; result bytes: 2031–5186; stale responses: 0</td></tr>
<tr><td>Hover</td><td>arity</td><td>0.243</td><td>p95: 0.339 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 224–224; stale responses: 0</td></tr>
<tr><td>Hover</td><td>languageserver</td><td>4.963</td><td>p95: 6.373 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 1880–1880; stale responses: 0</td></tr>
<tr><td>Hover</td><td>ark</td><td>11.782</td><td>p95: 13.947 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 1675–1675; stale responses: 0</td></tr>
<tr><td>Go to definition</td><td>arity</td><td>0.078</td><td>p95: 0.098 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 166–166; stale responses: 0</td></tr>
<tr><td>Go to definition</td><td>languageserver</td><td>1.044</td><td>p95: 1.363 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 166–166; stale responses: 0</td></tr>
<tr><td>Go to definition</td><td>ark</td><td>0.110</td><td>p95: 0.152 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 274–274; stale responses: 0</td></tr>
<tr><td>Find references</td><td>arity</td><td>0.077</td><td>p95: 0.115 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 335–335; stale responses: 0</td></tr>
<tr><td>Find references</td><td>languageserver</td><td>2.716</td><td>p95: 3.706 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 335–335; stale responses: 0</td></tr>
<tr><td>Find references</td><td>ark</td><td>0.187</td><td>p95: 0.223 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 335–335; stale responses: 0</td></tr>
<tr><td>Rename</td><td>arity</td><td>0.076</td><td>p95: 0.098 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 317–317; stale responses: 0</td></tr>
<tr><td>Rename</td><td>languageserver</td><td>2.827</td><td>p95: 3.482 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 317–317; stale responses: 0</td></tr>
<tr><td>Rename</td><td>ark</td><td>0.195</td><td>p95: 0.221 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 317–317; stale responses: 0</td></tr>
<tr><td>Completion</td><td>arity</td><td>0.102</td><td>p95: 0.121 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 341–341; stale responses: 0</td></tr>
<tr><td>Completion</td><td>languageserver</td><td>5.256</td><td>p95: 6.171 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 500–500; stale responses: 0</td></tr>
<tr><td>Completion</td><td>ark</td><td>25.979</td><td>p95: 32.242 ms; samples: 60; empty: 0; returned items: 2607–2607; result bytes: 711090–711090; stale responses: 0</td></tr>
<tr><td>Signature help</td><td>arity</td><td>5.879</td><td>p95: 10.984 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 448–448; stale responses: 0</td></tr>
<tr><td>Signature help</td><td>languageserver</td><td>6.951</td><td>p95: 10.047 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 229–229; stale responses: 0</td></tr>
<tr><td>Signature help</td><td>ark</td><td>10.791</td><td>p95: 25.605 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 459–459; stale responses: 0</td></tr>
<tr><td>Workspace symbols</td><td>arity</td><td>0.114</td><td>p95: 0.240 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 650–650; stale responses: 0</td></tr>
<tr><td>Workspace symbols</td><td>languageserver</td><td>4.513</td><td>p95: 8.441 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 647–647; stale responses: 0</td></tr>
<tr><td>Workspace symbols</td><td>ark</td><td>0.111</td><td>p95: 0.171 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 650–650; stale responses: 0</td></tr>
<tr><td>Folding ranges</td><td>arity</td><td>0.980</td><td>p95: 2.368 ms; samples: 60; empty: 0; returned items: 98–98; result bytes: 3237–3237; stale responses: 0</td></tr>
<tr><td>Folding ranges</td><td>languageserver</td><td>0.528</td><td>p95: 0.680 ms; samples: 60; empty: 0; returned items: 96–96; result bytes: 4613–4613; stale responses: 0</td></tr>
<tr><td>Folding ranges</td><td>ark</td><td>38.639</td><td>p95: 40.192 ms; samples: 60; empty: 0; returned items: 93–93; result bytes: 6380–6380; stale responses: 0</td></tr>
<tr><td>Project references</td><td>arity</td><td>1.574</td><td>p95: 2.498 ms; samples: 60; empty: 0; returned items: 68–68; result bytes: 12484–12484; stale responses: 0</td></tr>
<tr><td>Project references</td><td>languageserver</td><td>2.350</td><td>p95: 2.894 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 168–168; stale responses: 0</td></tr>
<tr><td>Project references</td><td>ark</td><td>2.278</td><td>p95: 2.604 ms; samples: 60; empty: 0; returned items: 65–65; result bytes: 11996–11996; stale responses: 0</td></tr>
<tr><td>Edit to definition</td><td>arity</td><td>9.475</td><td>p95: 11.558 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 166–166; stale responses: 0</td></tr>
<tr><td>Edit to definition</td><td>languageserver</td><td>32.359</td><td>p95: 61.481 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 166–166; stale responses: 54</td></tr>
<tr><td>Edit to definition</td><td>ark</td><td>4.016</td><td>p95: 6.046 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 274–274; stale responses: 0</td></tr>
</tbody>
</table>
</details>
</div>

### Resident memory

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">{"kind":"bar","points":[{"detail":"PSS: 27.0 MiB; processes: 1","document":"Initialized","tool":"arity","value":28.5},{"detail":"PSS: 695.2 MiB; processes: 6","document":"Initialized","tool":"languageserver","value":801.0},{"detail":"PSS: 115.7 MiB; processes: 1","document":"Initialized","tool":"ark","value":120.1},{"detail":"PSS: 281.3 MiB; processes: 1","document":"Files open","tool":"arity","value":282.9},{"detail":"PSS: 983.5 MiB; processes: 7","document":"Files open","tool":"languageserver","value":1111.5},{"detail":"PSS: 120.8 MiB; processes: 1","document":"Files open","tool":"ark","value":125.3},{"detail":"PSS: 266.5 MiB; processes: 1","document":"After edits","tool":"arity","value":268.2},{"detail":"PSS: 1271.9 MiB; processes: 7","document":"After edits","tool":"languageserver","value":1399.9},{"detail":"PSS: 227.6 MiB; processes: 1","document":"After edits","tool":"ark","value":232.1},{"detail":"PSS: 319.4 MiB; processes: 2","document":"Sampled peak","tool":"arity","value":321.1},{"detail":"PSS: 1271.9 MiB; processes: 10","document":"Sampled peak","tool":"languageserver","value":1399.9},{"detail":"PSS: 227.6 MiB; processes: 2","document":"Sampled peak","tool":"ark","value":232.1}],"value_title":"Median RSS (MiB)"}</script>
<figcaption>Median RSS (MiB) at each session stage. Hover a bar for PSS and process counts.</figcaption>
</figure>
<details class="bench-table"><summary>Data table</summary>
<table>
<thead><tr><th>Measurement</th><th>Server</th><th>Median RSS (MiB)</th><th>Details</th></tr></thead>
<tbody>
<tr><td>Initialized</td><td>arity</td><td>28.500</td><td>PSS: 27.0 MiB; processes: 1</td></tr>
<tr><td>Initialized</td><td>languageserver</td><td>801.000</td><td>PSS: 695.2 MiB; processes: 6</td></tr>
<tr><td>Initialized</td><td>ark</td><td>120.100</td><td>PSS: 115.7 MiB; processes: 1</td></tr>
<tr><td>Files open</td><td>arity</td><td>282.900</td><td>PSS: 281.3 MiB; processes: 1</td></tr>
<tr><td>Files open</td><td>languageserver</td><td>1111.500</td><td>PSS: 983.5 MiB; processes: 7</td></tr>
<tr><td>Files open</td><td>ark</td><td>125.300</td><td>PSS: 120.8 MiB; processes: 1</td></tr>
<tr><td>After edits</td><td>arity</td><td>268.200</td><td>PSS: 266.5 MiB; processes: 1</td></tr>
<tr><td>After edits</td><td>languageserver</td><td>1399.900</td><td>PSS: 1271.9 MiB; processes: 7</td></tr>
<tr><td>After edits</td><td>ark</td><td>232.100</td><td>PSS: 227.6 MiB; processes: 1</td></tr>
<tr><td>Sampled peak</td><td>arity</td><td>321.100</td><td>PSS: 319.4 MiB; processes: 2</td></tr>
<tr><td>Sampled peak</td><td>languageserver</td><td>1399.900</td><td>PSS: 1271.9 MiB; processes: 10</td></tr>
<tr><td>Sampled peak</td><td>ark</td><td>232.100</td><td>PSS: 227.6 MiB; processes: 2</td></tr>
</tbody>
</table>
</details>
</div>
