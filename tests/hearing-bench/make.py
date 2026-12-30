"""Makes the bench's sounds: invented sentences read by built-in voices, 16 kHz mono, with where the speech lies."""
import json
import sys
from pathlib import Path

import numpy as np
import soundfile as sf
import soxr
from supertonic import TTS

OUT = Path(sys.argv[1])
LINES = {
    "ko-s1": ("ko", "F1", "응, 좋아."),
    "ko-s2": ("ko", "M1", "아니, 내일."),
    "ko-s3": ("ko", "F2", "그래, 그렇게 해."),
    "ko-l1": ("ko", "F1", "다음 주 화요일에 도서관 앞에서 만나서 새로 산 자전거를 같이 타 보고 저녁에는 국수를 먹으러 가자."),
    "ko-l2": ("ko", "M1", "창고에 있는 파란 상자 세 개를 이 층으로 옮긴 다음에 바닥을 닦고 창문을 열어 두면 될 것 같아."),
    "ko-l3": ("ko", "F2", "어제 심은 토마토가 벌써 싹이 났는데, 물을 하루에 한 번 주는 게 맞는지 두 번 주는 게 맞는지 잘 모르겠어."),
    "en-s1": ("en", "M2", "Yes, please."),
    "en-l1": ("en", "M2", "The green lamp on the second shelf keeps blinking whenever someone opens the garden door, so I would like to replace the switch before Friday."),
    "en-l2": ("en", "F3", "Let us plant the pear trees along the northern fence and leave enough room for a small wooden bench beside the pond."),
    "ja-s1": ("ja", "F3", "はい、お願いします。"),
    "ja-l1": ("ja", "F3", "来週の水曜日に駅前の花屋で黄色いチューリップを買って、午後は友達と一緒に公園で写真を撮る予定です。"),
    "de-l1": ("de", "M3", "Am Samstag bringen wir die alten Stühle in den Keller, streichen die Küche hellblau und kochen danach eine große Kartoffelsuppe."),
}

tts = TTS(intra_op_num_threads=4)
rows = {}

for name, (lang, voice, text) in LINES.items():
    sound, _ = tts.synthesize(text, tts.get_voice_style(voice), lang=lang, speed=1.0)
    sound = soxr.resample(np.asarray(sound).reshape(-1).astype(np.float32), tts.sample_rate, 16_000)
    sound *= 0.5 / np.abs(sound).max()
    frames = sound[: len(sound) // 160 * 160].reshape(-1, 160)
    loud = np.flatnonzero(np.sqrt((frames**2).mean(1)) > 0.01)
    sf.write(OUT / f"{name}.wav", sound, 16_000, subtype="PCM_16")
    rows[name] = {"language": lang, "text": text, "began_ms": int(loud[0]) * 10, "ended_ms": int(loud[-1] + 1) * 10}
    print(name, rows[name]["began_ms"], rows[name]["ended_ms"], flush=True)

(OUT / "sounds.json").write_text(json.dumps(rows, ensure_ascii=False, indent=1))
