#!/usr/bin/env python3
"""Stack-frame gate for the flip-link firmware image.

flip-link places the stack at the bottom of DTCM (0x20000000) with
.data/.bss/.uninit above it, so the initial SP from the vector table
is exactly the stack size. A function whose frame exceeds that (the
2026-12-18 groovebox boot failure: RTIC init frame 82,432 B against a
47,728 B stack) faults on its first push and lockups silently, so
this gate measures real frames from disassembly instead of trusting
source-level reasoning:

  frame ~= largest `sub sp, #imm` + push/vpush register saves

and checks, with margin:
  * init path frame alone (interrupts are masked during RTIC init)
  * worst runtime nesting: largest EXTI dispatcher frame (software
    tasks, priorities 2-3) + DMA1_STR1 frame (audio, priority 4)
    + 256 B for exception stacking / RTIC glue

Usage: check_stack_frames.py <elf> [--objdump PATH]
Exit code 1 if any check exceeds 75% of the stack.
"""

import argparse
import os
import re
import subprocess
import sys

DTCM_BASE = 0x20000000
MARGIN_FRACTION = 0.75
EXCEPTION_ALLOWANCE = 256

FUNC_RE = re.compile(r"^[0-9a-f]+ <(.+)>:$")
SUB_SP_RE = re.compile(r"\bsub(?:\.w|w)?\s+sp,\s*(?:sp,\s*)?#(0x[0-9a-f]+|\d+)")
ADD_SP_RE = re.compile(r"\badd(?:\.w|w)?\s+sp,\s*(?:sp,\s*)?#(0x[0-9a-f]+|\d+)")
POP_RE = re.compile(r"\bpop(?:\.w)?\s+\{([^}]*)\}")
VPOP_RE = re.compile(r"\bvpop(?:\.w)?\s+\{([^}]*)\}")
PUSH_RE = re.compile(r"\bpush(?:\.w)?\s+\{([^}]*)\}")
VPUSH_RE = re.compile(r"\bvpush(?:\.w)?\s+\{([^}]*)\}")


def reg_count(reg_list):
    count = 0
    for part in reg_list.split(","):
        part = part.strip()
        if not part:
            continue
        if " - " in part:  # e.g. "d8 - d15"
            lo, hi = part.split(" - ")
            count += int(hi[1:]) - int(lo[1:]) + 1
        else:
            count += 1
    return count


def find_objdump():
    import glob
    import shutil

    found = shutil.which("llvm-objdump")
    if found:
        return found
    # llvm-tools-preview component of the pinned toolchain.
    candidates = sorted(
        glob.glob(
            os.path.expanduser(
                "~/.rustup/toolchains/*/lib/rustlib/*/bin/llvm-objdump"
            )
        )
    )
    if candidates:
        return candidates[-1]
    raise SystemExit(
        "llvm-objdump not found; install llvm-tools-preview or set OBJDUMP"
    )


def initial_sp(objdump, elf):
    out = subprocess.run(
        [objdump, "-s", "-j", ".vector_table", elf],
        capture_output=True, text=True, check=True,
    ).stdout
    for line in out.splitlines():
        match = re.match(r"\s*[0-9a-f]+ ((?:[0-9a-f]{2,8} ?)+)", line)
        if match:
            first_word = match.group(1).split()[0]
            return int.from_bytes(bytes.fromhex(first_word), "little")
    raise SystemExit("could not read initial SP from .vector_table")


def frames(objdump, elf):
    out = subprocess.run(
        [objdump, "-d", "--demangle", elf],
        capture_output=True, text=True, check=True,
    ).stdout
    result = {}
    current = None
    depth = peak = 0

    def flush():
        if current is not None:
            result[current] = max(result.get(current, 0), peak)

    for line in out.splitlines():
        match = FUNC_RE.match(line)
        if match:
            flush()
            current = match.group(1)
            depth = peak = 0
            continue
        if current is None:
            continue
        # Linear SP-depth simulation: prologue pushes/subs raise the
        # depth, epilogue pops/adds lower it; the peak is the frame.
        match = SUB_SP_RE.search(line)
        if match:
            depth += int(match.group(1), 0)
        match = ADD_SP_RE.search(line)
        if match:
            depth -= int(match.group(1), 0)
        match = PUSH_RE.search(line)
        if match:
            depth += 4 * reg_count(match.group(1))
        match = POP_RE.search(line)
        if match:
            depth -= 4 * reg_count(match.group(1))
        match = VPUSH_RE.search(line)
        if match:
            width = 8 if match.group(1).strip().startswith("d") else 4
            depth += width * reg_count(match.group(1))
        match = VPOP_RE.search(line)
        if match:
            width = 8 if match.group(1).strip().startswith("d") else 4
            depth -= width * reg_count(match.group(1))
        depth = max(depth, 0)
        peak = max(peak, depth)
    flush()
    return result


def largest_matching(frame_map, *needles):
    best_name, best = None, 0
    for name, size in frame_map.items():
        if any(needle in name for needle in needles) and size > best:
            best_name, best = name, size
    return best_name, best


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("elf")
    parser.add_argument("--objdump", default=os.environ.get("OBJDUMP"))
    args = parser.parse_args()
    if not args.objdump:
        args.objdump = find_objdump()

    sp = initial_sp(args.objdump, args.elf)
    stack = sp - DTCM_BASE
    if stack <= 0:
        raise SystemExit(f"implausible initial SP {sp:#x}")
    frame_map = frames(args.objdump, args.elf)

    print(f"initial SP {sp:#010x}, flip-link stack {stack} bytes")
    print("largest frames:")
    for name, size in sorted(frame_map.items(), key=lambda kv: -kv[1])[:12]:
        print(f"  {size:7d}  {name}")

    # Init path: the RTIC init frame plus the largest sequential
    # init helper it calls (helpers reuse the same stack region).
    rtic_name, rtic_init = largest_matching(frame_map, "__rtic_init_resources")
    helper_name, helper = largest_matching(
        frame_map, "::init_controller", "::init_dsp", "::init_queue",
        "init_in_place",
    )
    init_name, init = (
        f"{rtic_name} + {helper_name}",
        rtic_init + helper,
    )
    print(f"RTIC init frame:  {rtic_init} ({rtic_name})")
    print(f"largest init helper: {helper} ({helper_name})")
    dma_name, dma = largest_matching(frame_map, "DMA1_STR1")
    exti_name, exti = largest_matching(frame_map, "EXTI0", "EXTI1", "EXTI2")
    print(f"init frame:       {init} ({init_name})")
    print(f"DMA1_STR1 frame:  {dma} ({dma_name})")
    print(f"EXTI dispatcher:  {exti} ({exti_name})")

    limit = int(stack * MARGIN_FRACTION)
    # The dispatcher frame does not include callees such as
    # Controller::apply_input_snapshot, so add the largest remaining
    # function frame as the deepest task callee (conservative).
    others = {
        name: size
        for name, size in frame_map.items()
        if name not in (dma_name, exti_name)
        and "EXTI" not in name
        and "DMA1_STR1" not in name
        and "__rtic_init" not in name
        and "::init_" not in name
        and "init_in_place" not in name
    }
    callee_name, callee = max(others.items(), key=lambda kv: kv[1])
    print(f"largest task callee: {callee} ({callee_name})")
    nested = exti + dma + callee + EXCEPTION_ALLOWANCE
    print(f"worst nesting (EXTI + DMA + callee + {EXCEPTION_ALLOWANCE}): {nested}")
    print(f"gate limit (75% of stack): {limit}")
    failed = False
    if init > limit:
        print(f"FAIL: init frame {init} > {limit}")
        failed = True
    if nested > limit:
        print(f"FAIL: nested frames {nested} > {limit}")
        failed = True
    if failed:
        return 1
    print("stack frame gate: OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
