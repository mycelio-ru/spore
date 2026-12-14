#!/bin/sh
set -eu
cd "$(dirname "$0")"

hub=https://huggingface.co
spore=$hub/mycelio/spore/resolve/b987b70f78e00fcd380e113b93d821eddde213b8
ocr=$hub/PaddlePaddle/eslav_PP-OCRv5_mobile_rec_onnx/resolve/9a32171fc5718746875e1a261818884517975013

download() (
    url=$1
    digest=$2
    file=${3:-${url##*/}}
    if [ -f "$file" ] && printf '%s  %s\n' "$digest" "$file" | sha256sum --check --status; then
        return
    fi

    tmp=$(mktemp "$file.XXXXXX")
    trap 'rm -f "$tmp"' EXIT
    curl --fail --silent --show-error --location --retry 2 --output "$tmp" "$url"
    printf '%s  %s\n' "$digest" "$tmp" | sha256sum --check --status || {
        echo "SHA-256 mismatch: $file" >&2
        exit 1
    }
    mv "$tmp" "$file"
)

download "$spore/double/double.onnx"         3bab788fb15ea91571e73de8559b539b5ee74a7dfba01d9e978f91f48f9889e8
download "$spore/double/double-profile.onnx" 858140689b29a92f2324870fe90499ec48e235193fa8b1cd860ab87838ba50d2
download "$spore/dynamic/dynamic.onnx"       8a89d77672ad4f4a666d4c0a88a89c06c919dd6849cc1dd5e3ecfd64038e379f
download "$spore/pairs/pairs.onnx"           d19980cd51b56c01d9ce6f5a7a31d64ff753af0cba425edfd727d40c1e8f3eed

download "$hub/josazar/yolo26n-onnx/resolve/1c5ae3dbfafce0a5c9f187326dc45e1ceddcfb65/yolo26n.onnx" \
    5627079e1a5be5aa47a20b8c42bb0350831ea32d51cb38b729744dbeefe5548d
download "$hub/opencv/person_reid_youtureid/resolve/b7bb1eda63dd4035eb7fa48d13d31b818877fc1a/person_reid_youtu_2021nov.onnx" \
    0579683334d4b9440221606dcb461656dd0dc64143b18f48faedaced9b4f580d fastreid.onnx
download "$hub/occurra/vehicle_vit_clip_reid/resolve/44e911547f3949c621091ef44305a1f8dcbea4e3/vehicle_vit_clip_reid.onnx" \
    38d295c5c462877ca1e1e3fa3219557cc2a398c24cc7f15d53d840c5b5c05e53 vehiclereid.onnx
download "$ocr/inference.onnx" b3018ef2b09a0250b6e0c8e871c927098363e5fd4df890cc68e8358eb0aaf1bd paddleocr.onnx
download "$ocr/inference.yml"  025039bac23eb4a308efcefa4d58eab3af440767815c6ba6938468bf6353ee5a paddleocr.yml
