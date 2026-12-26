# Sourced by scripts that ask GitHub for something their job cannot go on without. `gh` asks again
# when GitHub's own server failed or the connection broke: one such answer (HTTP 502, "stream error
# ... CANCEL") ended a job that had waited hours for its turn. An answer that says no, such as a
# file that is not there, is final.

gh() {
    local folder status=1 wait
    folder="$(mktemp -d)"
    for wait in ${GH_AGAIN_AFTER:-5 15 30 60} end; do
        status=0
        command gh "$@" > "$folder/out" 2> "$folder/error" || status=$?
        if [[ $status -eq 0 || "$wait" == end ]] \
            || ! grep -qiE 'HTTP 5[0-9][0-9]|stream error|unexpected EOF|timeout|connection (reset|refused)|no such host' "$folder/error"; then
            break
        fi
        echo "GitHub did not answer ($(head -n 1 "$folder/error")); asking again in $wait s" >&2
        sleep "$wait"
    done
    cat "$folder/error" >&2
    if [[ $status -eq 0 ]]; then
        cat "$folder/out"
    fi
    rm -r "$folder"
    return "$status"
}
