"""Where a sampled run spent its CPU, by function: the limiter behind a
`ferrite-bench` number. Reads the text dump of a Windows Performance
Recorder CPU trace and counts, per function, the samples whose stack holds
it (inclusive) and the samples it was running (self).

    wpr -start CPU -filemode
    target/release/ferrite-bench.exe stream-delta --case heavy
    wpr -stop trace.etl
    _NT_SYMBOL_PATH=target/release xperf -i trace.etl -symbols -o trace.txt -a dumper
    python -I scripts/bench/stacks.py trace.txt --process ferrite-bench.exe \
        --within 'scenarios6stream' --exclude 'wait_for|run_for'

Profile a run you do not report: the sampler slows the work it watches.
Names are Rust v0 symbols, cut down to their identifiers.
"""

import argparse
import collections
import re

NUMBER = re.compile(r"(\d+)_?")
WORD = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def demangle(symbol: str) -> str:
    """`module::function` from a v0 symbol, roughly: its length-prefixed
    identifiers, the last four. Other symbols are kept as given."""
    _, _, name = symbol.partition("!")
    if not name.startswith("_R"):
        return symbol
    parts = []
    at = 2
    while at < len(name):
        number = NUMBER.match(name, at)
        if number and number.group(1) != "0":
            length = int(number.group(1))
            word = name[number.end() : number.end() + length]
            if len(word) == length and WORD.fullmatch(word):
                parts.append(word)
                at = number.end() + length
                continue
        at += 1
    parts = [part for part in parts if len(part) > 2]
    return "::".join(parts[-4:]) if parts else symbol


def samples(path, process):
    """Each sample of `process`: its thread and its stack, leaf first."""
    wanted = None
    stack = []
    with open(path, encoding="utf-8", errors="replace") as dump:
        for line in dump:
            stripped = line.lstrip()
            if stripped.startswith("SampledProfile,"):
                if wanted and stack:
                    yield wanted, stack
                fields = [f.strip() for f in stripped.split(",")]
                stack = []
                wanted = None
                if len(fields) > 4 and fields[2].startswith(process):
                    wanted = (fields[1], fields[3])
            elif stripped.startswith("Stack,") and wanted:
                fields = [f.strip() for f in stripped.split(",", 5)]
                if len(fields) == 6 and (fields[1], fields[2]) == wanted:
                    stack.append(fields[5])
        if wanted and stack:
            yield wanted, stack


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("dump")
    parser.add_argument("--process", default="ferrite-bench.exe")
    parser.add_argument("--thread", help="only this thread id (default: the busiest)")
    parser.add_argument("--within", help="only stacks holding a frame matching this")
    parser.add_argument("--exclude", help="drop stacks holding a frame matching this")
    parser.add_argument("--top", type=int, default=40)
    args = parser.parse_args()
    within = re.compile(args.within) if args.within else None
    exclude = re.compile(args.exclude) if args.exclude else None
    by_thread = collections.defaultdict(list)
    for (_, thread), stack in samples(args.dump, args.process):
        by_thread[thread].append(stack)
    for thread, stacks in sorted(by_thread.items(), key=lambda kv: -len(kv[1]))[:6]:
        print(f"thread {thread}: {len(stacks)} samples")
    thread = args.thread or max(by_thread, key=lambda t: len(by_thread[t]))
    kept = [
        s
        for s in by_thread[thread]
        if (not within or any(within.search(f) for f in s))
        and (not exclude or not any(exclude.search(f) for f in s))
    ]
    print(f"\nthread {thread}: {len(kept)} samples kept\n")
    inclusive = collections.Counter()
    leaf = collections.Counter()
    for stack in kept:
        names = [demangle(frame) for frame in stack]
        leaf[names[0]] += 1
        for name in set(names):
            inclusive[name] += 1
    total = max(len(kept), 1)
    print("inclusive")
    for name, count in inclusive.most_common(args.top):
        print(f"  {100 * count / total:5.1f}%  {name}")
    print("\nself")
    for name, count in leaf.most_common(args.top // 2):
        print(f"  {100 * count / total:5.1f}%  {name}")


if __name__ == "__main__":
    main()
