# stops the repo's halo.exe processes whose parent (the viewer that started them) is gone;
# a game under a live viewer, or any game not built in this repo (the user's dist bundle), is left alone
$all = Get-CimInstance Win32_Process
$ids = @{}; foreach ($p in $all) { $ids[[int]$p.ProcessId] = $p.Name }
foreach ($p in $all) {
  if ($p.Name -eq 'halo.exe' -and $p.ExecutablePath -like '*bevy-rt-test\opence*') {
    $parent = $ids[[int]$p.ParentProcessId]
    if ($parent -ne 'halo_rt.exe') {
      Write-Output "stopping orphaned halo.exe $($p.ProcessId) (parent $($p.ParentProcessId) gone)"
      Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
    }
  }
}
