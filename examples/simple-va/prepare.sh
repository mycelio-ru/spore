#!/bin/sh
set -eu
cd "$(dirname "$0")"

download() (
    url=$1
    dest=$2
    digest=$3
    if [ -f "$dest" ] && printf '%s  %s\n' "$digest" "$dest" | sha256sum --check --status; then
        return
    fi
    mkdir -p "$(dirname "$dest")"
    tmp=$(mktemp "$dest.XXXXXX")
    trap 'rm -f "$tmp"' EXIT
    curl --fail --location --retry 2 --output "$tmp" "$url"
    printf '%s  %s\n' "$digest" "$tmp" | sha256sum --check --status || {
        echo "SHA-256 mismatch: $dest" >&2
        exit 1
    }
    mv "$tmp" "$dest"
)

download 'https://huggingface.co/josazar/yolo26n-onnx/resolve/1c5ae3dbfafce0a5c9f187326dc45e1ceddcfb65/yolo26n.onnx' \
    asset/yolo26n.onnx \
    5627079e1a5be5aa47a20b8c42bb0350831ea32d51cb38b729744dbeefe5548d
download 'https://raw.githubusercontent.com/intel-iot-devkit/sample-videos/57978890822836f2b4743852f04f62fc511757e4/person-bicycle-car-detection.mp4' \
    asset/person-bicycle-car-detection.mp4 \
    452b11b7e0efbd019f1d9570d0c790e90416ad4ad29eec6003872d08443140ef

case "$(uname -s)-$(uname -m)" in
    Linux-x86_64)
        arch=x64
        sha=1fa4dcaef22f6f7d5cd81b28c2800414350c10116f5fdd46a2160082551c5f9b ;;
    Linux-aarch64)
        arch=aarch64
        sha=7c63c73560ed76b1fac6cff8204ffe34fe180e70d6582b5332ec094810241e5c ;;
    *)
        echo 'Set ORT_DYLIB_PATH to your ONNX Runtime library before starting Spore.'
        exit 0 ;;
esac

version=1.23.2
package="onnxruntime-linux-$arch-$version"
if [ ! -f "asset/$package/lib/libonnxruntime.so.1" ]; then
    download "https://github.com/microsoft/onnxruntime/releases/download/v$version/$package.tgz" \
        "asset/$package.tgz" "$sha"
    staging=$(mktemp -d asset/.ort-XXXXXX)
    trap 'rm -rf "$staging"' EXIT
    tar -xzf "asset/$package.tgz" -C "$staging"
    mv -nT "$staging/$package" "asset/$package"
fi
ln -sfnT "$package" asset/onnxruntime
