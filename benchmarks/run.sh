set -eu
umask 077
export PYTHONPATH=benchmarks DOCKER_DEFAULT_PLATFORM=linux/amd64
unset REGRADE_TRIAL
issue=$1 agent=$2
shift 2
count=0
while read -r id; do
    if [[ $issue == all || $issue == "${id##*-}" || $issue == "$id" ]]; then
        set -- "$@" -i "swe-bench/$id"
        count=$((count + 1))
    fi
done < benchmarks/mini.txt
((count)) || { echo "Unknown issue $issue. See benchmarks/mini.txt" >&2; exit 1; }

if [[ $agent == Replay ]]; then
    ((count == 1)) || { echo "Choose one issue per patch" >&2; exit 1; }
    [[ -f ${PATCH:-} ]] || { echo "Missing patch ${PATCH:-}" >&2; exit 1; }
elif [[ -n ${TRIAL_LIMIT:-} ]]; then
    set -- "$@" --ak "trial_limit=$TRIAL_LIMIT"
fi
exec harbor run -d swe-bench/swe-bench-verified@2 -o target/jobs -n 1 -a "verified:$agent" "$@"
