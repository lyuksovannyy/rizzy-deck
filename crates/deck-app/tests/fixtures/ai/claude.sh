#!/bin/sh
# Stands in for the claude program: prints what it prints, for a few questions.
PATH=/usr/bin:/bin
export PATH
if [ "$1" = "--version" ]; then
    echo "2.1.9 (Claude Code)"
    exit 0
fi

event() { printf '{"type":"stream_event","event":%s,"parent_tool_use_id":null}\n' "$1"; }
begin() { event "{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"$1\",\"$1\":\"\"}}"; }
say() { event "{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"$1\"}}"; }
think() { event "{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"$1\"}}"; }
message() { event "{\"type\":\"message_start\",\"message\":{\"id\":\"$1\",\"model\":\"claude-opus-5\"}}"; }
finish() {
    printf '%s\n' '{"type":"result","is_error":false,"stop_reason":"end_turn","result":"","total_cost_usd":0.0042,"usage":{"input_tokens":1200,"output_tokens":340}}'
}

question=$(tail -n 1)
printf '%s\n' '{"type":"system","subtype":"init","model":"claude-opus-5"}'
case "$question" in
*fail*)
    printf '%s\n' '{"type":"result","is_error":true,"result":"Please run /login first"}'
    exit 1
    ;;
*crash*)
    # Answers once, and fails from then on.
    if [ -e "$0.crashed" ]; then
        printf '%s\n' '{"type":"result","is_error":true,"result":"the disk is full"}'
        exit 3
    fi
    : >"$0.crashed"
    message m1
    begin text
    say "The first answer."
    finish
    ;;
*hang*)
    # Answers once, and says nothing from then on.
    [ -e "$0.hung" ] && exec sleep 60
    : >"$0.hung"
    message m1
    begin text
    say "The first answer."
    finish
    ;;
*wait*)
    message m1
    begin text
    say "This is the start of a"
    exec sleep 60
    ;;
*slow*)
    message m1
    begin text
    say "The beginning, "
    sleep 0.5
    say "and the end."
    finish
    ;;
*silent*)
    exec sleep 60
    ;;
*long*)
    message m1
    begin text
    i=0
    while [ $i -lt 300 ]; do
        say "Sentence $i of a long answer, with **bold** and \`code\` in it. "
        [ $((i % 6)) -eq 5 ] && say '\n\n'
        i=$((i + 1))
        sleep 0.004
    done
    finish
    ;;
*mount*)
    message m1
    begin thinking
    think "The user wants a drive that mounts itself. "
    think "An entry in fstab does that; nofail keeps the computer starting without the drive."
    printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/etc/fstab"}}]},"parent_tool_use_id":null}'
    printf '%s\n' '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]},"parent_tool_use_id":null}'
    message m2
    begin text
    say 'Add a line to `/etc/fstab`. First find the identifier of the drive:\n\n'
    say '```sh\nlsblk -f\n```\n\nThen add this, with your own identifier:\n\n'
    say '```fstab\nUUID=1b2c-3d4e  /mnt/media  ext4  defaults,nofail,x-systemd.device-timeout=5s  0  2\n```\n\n'
    say 'What the options do:\n\n| Option | Effect |\n|---|---|\n| `nofail` | The computer starts without the drive |\n| `device-timeout` | Waits 5 seconds instead of 90 |\n\n'
    say '1. Run `sudo mount -a` to try it.\n2. If nothing is printed, it works.\n\nThe [Arch wiki](https://wiki.archlinux.org/title/Fstab) lists every option.'
    finish
    ;;
*)
    message m1
    begin text
    say "You asked: "
    say "$(printf '%s' "$question" | tr -d '"\\')"
    finish
    ;;
esac
