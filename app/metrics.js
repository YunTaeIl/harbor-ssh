const { performance } = require('node:perf_hooks')

const linux = [
  'export LC_ALL=C; test -r /proc/stat || exit 1',
  "awk '/^cpu / {t=0; for(i=2;i<=9;i++) t+=$i; printf \"ticks %.0f %.0f\\n\",t,$5+$6; exit}' /proc/stat",
  "awk '/^MemTotal:/ {t=$2} /^MemAvailable:/ {a=$2; ok=1} END {if(ok) printf \"memory %.0f %.0f\\n\",(t-a)*1024,t*1024}' /proc/meminfo",
  "df -Pk / | awk 'NR==2 && $(NF-4)>0 {printf \"disk %.0f %.0f\\n\",$(NF-3)*1024,$(NF-4)*1024}'",
  "test -r /proc/net/dev && awk -F: 'NR>2 {gsub(/ /,\"\",$1); if($1!=\"lo\") {gsub(/^ +/,\"\",$2); split($2,a,/ +/); r+=a[1]; s+=a[9]}} END {printf \"net %.0f %.0f\\n\",r,s}' /proc/net/dev"
].join('\n')

const windows = 'powershell.exe -NoProfile -NonInteractive -EncodedCommand ' +
  Buffer.from([
    "$cpu=(Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -Filter \"Name='_Total'\").PercentProcessorTime",
    "if ($null -ne $cpu) { Write-Output ('cpu ' + $cpu) }",
    '$m=Get-CimInstance Win32_OperatingSystem',
    'if ($m) { "memory $(([long]$m.TotalVisibleMemorySize-$m.FreePhysicalMemory)*1024) $([long]$m.TotalVisibleMemorySize*1024)" }',
    "$d=Get-CimInstance Win32_LogicalDisk -Filter (\"DeviceID='\"+$env:SystemDrive+\"'\")",
    'if ($d) { "disk $($d.Size-$d.FreeSpace) $($d.Size)" }',
    '$n=Get-NetAdapterStatistics -ErrorAction SilentlyContinue',
    'if ($n) { "net $(($n | Measure-Object ReceivedBytes -Sum).Sum) $(($n | Measure-Object SentBytes -Sum).Sum)" }'
  ].join('\n'), 'utf16le').toString('base64')

function collect(connection, cmd) {
  const { signal } = connection.abort
  return new Promise((resolve, reject) => {
    let channel, settled = false, output = ''
    const stop = () => finish(Error('상태 조회가 중단되었습니다.'))
    const timer = setTimeout(stop, 9000)
    function finish(err) {
      if (settled) return
      settled = true
      clearTimeout(timer)
      signal.removeEventListener('abort', stop)
      if (err) { channel?.close(); reject(err) } else resolve(output)
    }
    if (signal.aborted) return stop()
    signal.addEventListener('abort', stop, {once:true})
    connection.client.exec(cmd, (err, stream) => {
      if (err) return finish(err)
      if (settled) { stream.close(); return }
      channel = stream
      stream.on('data', chunk => {
        output += chunk.toString('utf8')
        if (output.length > 16384) stop()
      })
      stream.stderr.resume()
      stream.on('error', finish)
      stream.on('close', () => finish())
    })
  })
}

function parse(output) {
  const values = {}
  for (const line of output.trim().split(/\r?\n/)) {
    const [key,...fields] = line.trim().split(/\s+/)
    if (!['ticks','cpu','memory','disk','net'].includes(key)) continue
    const nums = fields.map(Number)
    if (nums.length === (key === 'cpu' ? 1 : 2) && nums.every(n => Number.isFinite(n) && n >= 0)) values[key] = nums
  }
  return values
}

async function sample(c) {
  // A host that never produced a reading is probed twice at most; repeating
  // unknown commands forever only fills its audit log.
  if (c.unsupported) return { unavailable:true, stopped:true }
  const miss = () => { if (!c.platform && (c.misses = (c.misses || 0) + 1) >= 2) c.unsupported = true }
  let result
  try {
    for (const platform of c.platform ? [c.platform] : ['linux','windows']) {
      const data = parse(await collect(c, platform === 'linux' ? linux : windows))
      if (Object.keys(data).length) { result = data; c.platform = platform; break }
    }
  } catch (err) { miss(); throw err }
  if (!result) { miss(); return { unavailable:true, stopped:!!c.unsupported } }
  const now = performance.now(), prev = c.previous
  c.previous = { ...result, now }
  let cpu = result.cpu?.[0] ?? null, network = null
  if (prev?.ticks && result.ticks) {
    const total = result.ticks[0] - prev.ticks[0]
    const idle = result.ticks[1] - prev.ticks[1]
    if (total > 0 && idle >= 0) cpu = 100 * (1 - idle / total)
  }
  if (prev?.net && result.net && now > prev.now && result.net.every((v,i) => v >= prev.net[i]))
    network = result.net.map((v,i) => (v-prev.net[i])*1000/(now-prev.now))
  return { cpu: cpu === null ? null : Math.round(Math.max(0,Math.min(100,cpu))),
    memory:result.memory, disk:result.disk, network, platform:c.platform }
}
module.exports = { sample }
