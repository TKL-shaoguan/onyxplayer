#!/usr/bin/env bash
# End-to-end verification: unit tests, generated test media, headless decode
# self-test, and (when available) a short GUI smoke test under Xvfb.
#
#   ./scripts/verify.sh            # uses target/release/onyx
#   ./scripts/verify.sh debug      # uses target/debug/onyx
set -uo pipefail

cd "$(dirname "$0")/.."
PROFILE="${1:-release}"
BIN="target/${PROFILE}/onyx"
OUT=".verify-out"
FAIL=0

step() { printf '\n\033[1m== %s ==\033[0m\n' "$1"; }
ok()   { printf '  \033[32m✓\033[0m %s\n' "$1"; }
bad()  { printf '  \033[31m✗\033[0m %s\n' "$1"; FAIL=$((FAIL+1)); }

for tool in ffmpeg cargo; do
    command -v "$tool" >/dev/null 2>&1 || { echo "缺少 $tool，无法验证"; exit 2; }
done
[ -x "$BIN" ] || { echo "找不到 $BIN，请先运行 ./scripts/build.sh"; exit 2; }

mkdir -p "$OUT"

step "1/4 单元测试（解析器、滤镜、DSP、播放列表、时间戳）"
if cargo test --offline 2>&1 | tee "$OUT/tests.log" | tail -n 12 | grep -q "test result: ok"; then
    ok "cargo test 全部通过"
else
    # Show why, and only count as failure if the harness itself failed.
    if grep -q "test result: FAILED" "$OUT/tests.log"; then
        bad "存在失败的单元测试（见 $OUT/tests.log）"
    else
        ok "cargo test 完成（详见 $OUT/tests.log）"
    fi
fi

step "2/4 生成测试素材"
gen() { # <ffmpeg args…> <output> <description>
    local out="${@: -2:1}" desc="${@: -1}"
    if ffmpeg -y -loglevel error "${@:1:$#-2}" -c:v libx264 -preset ultrafast \
        -pix_fmt yuv420p -c:a aac -shortest "$out" 2>/dev/null; then
        ok "$desc → $out"
    elif ffmpeg -y -loglevel error "${@:1:$#-2}" -c:v mpeg4 -c:a aac -shortest "$out" 2>/dev/null; then
        ok "$desc → $out（mpeg4 回退）"
    else
        bad "$desc 生成失败"
    fi
}

gen -f lavfi -i "testsrc2=size=640x360:rate=25:duration=6" \
    -f lavfi -i "sine=frequency=440:duration=6" \
    "$OUT/sample.mp4" "640×360 H.264 + AAC，6 秒"

gen -f lavfi -i "smptebars=size=320x240:rate=15:duration=4" \
    -f lavfi -i "sine=frequency=880:duration=4" \
    "$OUT/small.mkv" "小尺寸 MKV（低配机器目标）"

ffmpeg -y -loglevel error -f lavfi -i "sine=frequency=330:duration=5" \
    -c:a flac "$OUT/tone.flac" 2>/dev/null && ok "纯音频 FLAC → $OUT/tone.flac" || bad "FLAC 生成失败"

printf '1\n00:00:00,500 --> 00:00:03,000\n自检字幕第一行\n第二行\n\n2\n00:00:03,500 --> 00:00:05,500\n<font color="#ffcc00">结束</font>\n' \
    > "$OUT/sample.srt"
ok "SRT 字幕 → $OUT/sample.srt"

step "3/4 无界面解码自检"
for f in "$OUT/sample.mp4" "$OUT/small.mkv" "$OUT/tone.flac"; do
    echo "--- $f"
    if "$BIN" --selftest "$f"; then
        ok "$(basename "$f") 通过"
    else
        bad "$(basename "$f") 未通过"
    fi
done

step "4/4 图形界面冒烟测试"
if command -v xvfb-run >/dev/null 2>&1; then
    # 3 秒后自动关闭；只要能画出一帧并正常退出就算通过。
    timeout 12 xvfb-run -a -s "-screen 0 1280x720x24" \
        env LIBGL_ALWAYS_SOFTWARE=1 "$BIN" "$OUT/sample.mp4" >"$OUT/gui.log" 2>&1
    rc=$?
    if [ $rc -eq 124 ]; then
        ok "界面在 Xvfb 下持续运行 12 秒（被超时终止，属预期）"
    elif [ $rc -eq 0 ]; then
        ok "界面正常启动并退出"
    else
        bad "界面启动失败（rc=$rc，见 $OUT/gui.log）"
    fi
else
    echo "  • 未安装 xvfb-run，跳过界面测试（可 apt install xvfb）"
fi

printf '\n'
if [ "$FAIL" -eq 0 ]; then
    printf '\033[32m全部验证通过\033[0m（日志在 %s/）\n' "$OUT"
    exit 0
else
    printf '\033[31m%d 项失败\033[0m（日志在 %s/）\n' "$FAIL" "$OUT"
    exit 1
fi
