- **arity**: `0.31.0`
- **air**: `0.13.0`
- **styler**: `1.11.0`

<details>
<summary>Measurement details</summary>

- **backend**: hyperfine (min runs: 3)
- **host**: linux/x86_64, AMD Ryzen 9 7900 12-Core Processor
- **generated**: 2026-11-25T07:11:56Z

</details>

### Single files

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">[{"document":"MASS/polr.R","tool":"arity","mean_ms":4.2708,"stddev_ms":0.7985,"min_ms":3.2407,"max_ms":13.3517},{"document":"MASS/polr.R","tool":"air","mean_ms":4.7918,"stddev_ms":0.352,"min_ms":4.2234,"max_ms":5.9276},{"document":"MASS/polr.R","tool":"styler","mean_ms":2918.4963,"stddev_ms":24.3648,"min_ms":2901.1808,"max_ms":2946.3576},{"document":"tidyr/pivot-wide.R","tool":"arity","mean_ms":3.6379,"stddev_ms":0.5564,"min_ms":2.7279,"max_ms":6.9879},{"document":"tidyr/pivot-wide.R","tool":"air","mean_ms":3.1843,"stddev_ms":0.3783,"min_ms":2.6154,"max_ms":4.7064},{"document":"tidyr/pivot-wide.R","tool":"styler","mean_ms":1748.9583,"stddev_ms":66.4567,"min_ms":1683.6105,"max_ms":1816.4711},{"document":"small","tool":"arity","mean_ms":6.5863,"stddev_ms":2.1559,"min_ms":4.3103,"max_ms":18.1592},{"document":"small","tool":"air","mean_ms":13.9503,"stddev_ms":0.8177,"min_ms":12.5478,"max_ms":16.3397},{"document":"small","tool":"styler","mean_ms":14025.6846,"stddev_ms":1138.7208,"min_ms":13138.7043,"max_ms":15309.7902},{"document":"large","tool":"arity","mean_ms":42.3533,"stddev_ms":6.5481,"min_ms":37.1178,"max_ms":68.5415},{"document":"large","tool":"air","mean_ms":133.9001,"stddev_ms":2.8556,"min_ms":129.9381,"max_ms":138.6219}]</script>
<figcaption>Mean formatting time by file, including process startup.</figcaption>
</figure>
<noscript>Enable JavaScript for the interactive chart; the data table below has the same numbers.</noscript>
<details class="bench-table">
<summary>Data table</summary>
<h5>MASS/polr.R (19787 bytes, 534 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>4.2708</td><td>3.2407</td><td>13.3517</td></tr>
<tr><td>air</td><td>4.7918</td><td>4.2234</td><td>5.9276</td></tr>
<tr><td>styler</td><td>2918.4963</td><td>2901.1808</td><td>2946.3576</td></tr>
</tbody>
</table>
<h5>tidyr/pivot-wide.R (23349 bytes, 807 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>3.6379</td><td>2.7279</td><td>6.9879</td></tr>
<tr><td>air</td><td>3.1843</td><td>2.6154</td><td>4.7064</td></tr>
<tr><td>styler</td><td>1748.9583</td><td>1683.6105</td><td>1816.4711</td></tr>
</tbody>
</table>
<h5>small (148330 bytes, 10170 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>6.5863</td><td>4.3103</td><td>18.1592</td></tr>
<tr><td>air</td><td>13.9503</td><td>12.5478</td><td>16.3397</td></tr>
<tr><td>styler</td><td>14025.6846</td><td>13138.7043</td><td>15309.7902</td></tr>
</tbody>
</table>
<h5>large (1779960 bytes, 122040 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>42.3533</td><td>37.1178</td><td>68.5415</td></tr>
<tr><td>air</td><td>133.9001</td><td>129.9381</td><td>138.6219</td></tr>
</tbody>
</table>
</details>
</div>

### Projects

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">[{"document":"tidyr","tool":"arity","mean_ms":20.686,"stddev_ms":0.6153,"min_ms":18.9913,"max_ms":22.0084},{"document":"tidyr","tool":"air","mean_ms":17.9184,"stddev_ms":0.6536,"min_ms":16.6688,"max_ms":19.5397},{"document":"MASS","tool":"arity","mean_ms":29.9188,"stddev_ms":1.154,"min_ms":28.0552,"max_ms":32.9356},{"document":"MASS","tool":"air","mean_ms":32.0778,"stddev_ms":0.915,"min_ms":30.4016,"max_ms":35.477}]</script>
<figcaption>Mean time to check formatting in the R/ source trees of tidyr and MASS.</figcaption>
</figure>
<noscript>Enable JavaScript for the interactive chart; the data table below has the same numbers.</noscript>
<details class="bench-table">
<summary>Data table</summary>
<h5>tidyr (245685 bytes, 8774 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>20.6860</td><td>18.9913</td><td>22.0084</td></tr>
<tr><td>air</td><td>17.9184</td><td>16.6688</td><td>19.5397</td></tr>
</tbody>
</table>
<h5>MASS (214820 bytes, 5951 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>29.9188</td><td>28.0552</td><td>32.9356</td></tr>
<tr><td>air</td><td>32.0778</td><td>30.4016</td><td>35.4770</td></tr>
</tbody>
</table>
</details>
</div>
