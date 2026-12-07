- **arity**: `0.32.0`
- **jarl**: `0.7.1`
- **lintr**: `3.4.0`

<details>
<summary>Measurement details</summary>

- **backend**: hyperfine (min runs: 3)
- **host**: linux/x86_64, AMD Ryzen 7 8700G w/ Radeon 780M Graphics
- **generated**: 2026-12-07T21:23:40Z

</details>

### Single files

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">[{"document":"MASS/polr.R","tool":"arity","mean_ms":66.9475,"stddev_ms":3.5095,"min_ms":61.2918,"max_ms":79.9299},{"document":"MASS/polr.R","tool":"jarl","mean_ms":17.0029,"stddev_ms":0.6756,"min_ms":15.6113,"max_ms":19.1993},{"document":"MASS/polr.R","tool":"lintr","mean_ms":797.2069,"stddev_ms":1.5554,"min_ms":795.4235,"max_ms":798.2821},{"document":"tidyr/pivot-wide.R","tool":"arity","mean_ms":51.933,"stddev_ms":1.9186,"min_ms":48.1408,"max_ms":56.4122},{"document":"tidyr/pivot-wide.R","tool":"jarl","mean_ms":14.2279,"stddev_ms":0.8316,"min_ms":13.0072,"max_ms":16.5947},{"document":"tidyr/pivot-wide.R","tool":"lintr","mean_ms":785.9502,"stddev_ms":4.2193,"min_ms":782.0172,"max_ms":790.407},{"document":"small","tool":"arity","mean_ms":53.6408,"stddev_ms":0.8269,"min_ms":52.0513,"max_ms":56.1349},{"document":"small","tool":"jarl","mean_ms":28.7054,"stddev_ms":0.7308,"min_ms":27.0129,"max_ms":30.47},{"document":"small","tool":"lintr","mean_ms":7735.255,"stddev_ms":318.114,"min_ms":7498.2365,"max_ms":8096.7934},{"document":"large","tool":"arity","mean_ms":2549.7371,"stddev_ms":13.6603,"min_ms":2538.4217,"max_ms":2564.9119},{"document":"large","tool":"jarl","mean_ms":844.8823,"stddev_ms":0.4988,"min_ms":844.3677,"max_ms":845.3636}]</script>
<figcaption>Mean linting time by file, including process startup.</figcaption>
</figure>
<noscript>Enable JavaScript for the interactive chart; the data table below has the same numbers.</noscript>
<details class="bench-table">
<summary>Data table</summary>
<h5>MASS/polr.R (19787 bytes, 534 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>66.9475</td><td>61.2918</td><td>79.9299</td></tr>
<tr><td>jarl</td><td>17.0029</td><td>15.6113</td><td>19.1993</td></tr>
<tr><td>lintr</td><td>797.2069</td><td>795.4235</td><td>798.2821</td></tr>
</tbody>
</table>
<h5>tidyr/pivot-wide.R (23349 bytes, 807 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>51.9330</td><td>48.1408</td><td>56.4122</td></tr>
<tr><td>jarl</td><td>14.2279</td><td>13.0072</td><td>16.5947</td></tr>
<tr><td>lintr</td><td>785.9502</td><td>782.0172</td><td>790.4070</td></tr>
</tbody>
</table>
<h5>small (148330 bytes, 10170 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>53.6408</td><td>52.0513</td><td>56.1349</td></tr>
<tr><td>jarl</td><td>28.7054</td><td>27.0129</td><td>30.4700</td></tr>
<tr><td>lintr</td><td>7735.2550</td><td>7498.2365</td><td>8096.7934</td></tr>
</tbody>
</table>
<h5>large (1779960 bytes, 122040 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>2549.7371</td><td>2538.4217</td><td>2564.9119</td></tr>
<tr><td>jarl</td><td>844.8823</td><td>844.3677</td><td>845.3636</td></tr>
</tbody>
</table>
</details>
</div>

### Projects

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">[{"document":"tidyr","tool":"arity","mean_ms":54.3472,"stddev_ms":2.1157,"min_ms":49.8386,"max_ms":60.302},{"document":"tidyr","tool":"jarl","mean_ms":16.8095,"stddev_ms":0.9325,"min_ms":14.8422,"max_ms":19.6968},{"document":"tidyr","tool":"lintr","mean_ms":7082.6245,"stddev_ms":31.0501,"min_ms":7055.9581,"max_ms":7116.7131},{"document":"MASS","tool":"arity","mean_ms":70.4333,"stddev_ms":3.5603,"min_ms":65.96,"max_ms":85.0821},{"document":"MASS","tool":"jarl","mean_ms":22.6814,"stddev_ms":1.3555,"min_ms":19.747,"max_ms":26.8025},{"document":"MASS","tool":"lintr","mean_ms":7021.7318,"stddev_ms":41.9021,"min_ms":6985.1169,"max_ms":7067.4308}]</script>
<figcaption>Mean time to lint the R/ source trees of tidyr and MASS.</figcaption>
</figure>
<noscript>Enable JavaScript for the interactive chart; the data table below has the same numbers.</noscript>
<details class="bench-table">
<summary>Data table</summary>
<h5>tidyr (245685 bytes, 8774 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>54.3472</td><td>49.8386</td><td>60.3020</td></tr>
<tr><td>jarl</td><td>16.8095</td><td>14.8422</td><td>19.6968</td></tr>
<tr><td>lintr</td><td>7082.6245</td><td>7055.9581</td><td>7116.7131</td></tr>
</tbody>
</table>
<h5>MASS (214820 bytes, 5951 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>70.4333</td><td>65.9600</td><td>85.0821</td></tr>
<tr><td>jarl</td><td>22.6814</td><td>19.7470</td><td>26.8025</td></tr>
<tr><td>lintr</td><td>7021.7318</td><td>6985.1169</td><td>7067.4308</td></tr>
</tbody>
</table>
</details>
</div>
