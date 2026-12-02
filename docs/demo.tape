# Regenerate with: vhs docs/demo.tape
Output docs/demo.gif

Set Shell "bash"
Set FontSize 16
Set Width 1300
Set Height 650
Set Padding 16
Set Theme "Catppuccin Mocha"
Set TypingSpeed 60ms

# Keep demo crashes out of your real history
Env BOXDOC_DATA_DIR "/tmp/boxdoc-demo"

# ---- off-camera setup ----
Hide
Type "rm -rf /tmp/boxdoc-demo; export PATH=$PWD/target/release:$PATH" Enter
Type "boxdoc record >/dev/null 2>&1 &" Enter
Sleep 2s
Type "docker run -d --label=boxdoc-demo=1 --name api   --cpus 0.2 --memory 128m boxdoc-stress:test cpu 2 >/dev/null" Enter
Type "docker run -d --label=boxdoc-demo=1 --name cache --memory 64m boxdoc-stress:test mem 60 50 >/dev/null" Enter
Type "docker run -d --label=boxdoc-demo=1 --name web   boxdoc-stress:test sleep >/dev/null" Enter
Type "docker run -d --label=boxdoc-demo=1 --name db    --cpus 1 --memory 256m boxdoc-stress:test sleep >/dev/null" Enter
Type "docker run -d --label=boxdoc-demo=1 --name worker --memory 32m --memory-swap 32m boxdoc-stress:test mem 100 100 >/dev/null" Enter
Sleep 8s
Type "clear" Enter
Show

# ---- on camera ----
Type "boxdoc"
Sleep 500ms
Enter
Sleep 4s
Down
Sleep 1.5s
Down
Sleep 1.5s
Up
Up
Sleep 1.5s
Tab
Sleep 3s
Type "?"
Sleep 2s
Escape
Sleep 500ms
Type "q"
Sleep 500ms
Type "boxdoc check"
Enter
Sleep 4s

# ---- off-camera cleanup ----
Hide
Type "kill %1; docker rm -f $(docker ps -aq --filter label=boxdoc-demo) >/dev/null" Enter