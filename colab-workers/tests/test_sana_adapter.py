"""CPU-only tests for the Colab SANA adapter."""

import io
import json
import subprocess
import sys
import tempfile
import unittest
from contextlib import contextmanager
from pathlib import Path
from types import ModuleType
from unittest.mock import patch

import sana_adapter as worker


class SanaAdapterTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.cache = Path(temporary.name)
        self.hub = ModuleType("huggingface_hub")
        self.downloads = []
        self.hub.hf_hub_download = self.download_file
        self.hub.snapshot_download = self.download_snapshot

    def download_file(self, repo, filename, *, revision, **kwargs):
        return str(Path(self.download_snapshot(repo, revision=revision, allow_patterns=[filename])) / filename)

    def download_snapshot(self, repo, *, revision, allow_patterns, **kwargs):
        self.downloads.append((repo, revision, tuple(allow_patterns)))
        path = self.cache / "hub" / repo / revision
        for filename in allow_patterns:
            artifact = path / filename
            artifact.parent.mkdir(parents=True, exist_ok=True)
            artifact.touch()
        return str(path)

    @contextmanager
    def mock_prepare(self):
        def source(directory):
            source = directory / f"Sana-{worker._SANA_REVISION}"
            (source / "diffusion").mkdir(parents=True)
            (source / "diffusion" / "__init__.py").touch()
            (source / "tools").mkdir()
            (source / "tools" / "download.py").touch()
            return source

        def run(operation, model, root, work):
            self.assertEqual(operation, "prepare")
            self.assertEqual(root.parent, work)
            worker._sana_prepare_files(root, model)

        with (
            patch.dict("os.environ", {"HOME": str(self.cache)}),
            patch.dict(sys.modules, {"huggingface_hub": self.hub}),
            patch.object(worker, "_sana_download_source", side_effect=source),
            patch.object(worker, "_sana_run", side_effect=run),
        ):
            yield

    def test_prepares_pinned_artifacts_and_reuses_cache(self):
        with self.mock_prepare():
            first = worker.prepare_sana("sana-video-2.0")
            second = worker.prepare_sana("sana-video-2.5")
            self.assertEqual(worker.prepare_sana("sana-video-2.0"), first)
        self.assertNotEqual(first, second)
        self.assertEqual(len(self.downloads), 6)
        self.assertEqual(self.downloads[0], (
            "Efficient-Large-Model/SANA-Video_2.0_5B_720p_4step",
            "54ff42899312497caabce145ad9d15e012721622",
            ("checkpoints/SANA_Video_2.0_5B_720p_4step.pth",),
        ))
        self.assertEqual(self.downloads[3], (
            "Efficient-Large-Model/SANA-Video_2.5",
            "54733dd4edc7cdc535fecc533d7bd6a630a91f0d",
            ("checkpoints/SANA_Video_2.5_fewstep.safetensors",),
        ))
        self.assertTrue(all("MiniMax" not in repo for repo, _, _ in self.downloads))
        self.assertEqual(self.downloads[5][2], ("vae/config.json", "vae/diffusion_pytorch_model.safetensors"))

    def test_failed_preparation_can_be_retried(self):
        model = "sana-video-2.0"
        with patch.dict("os.environ", {"HOME": str(self.cache)}):
            with patch.object(worker, "_sana_run", side_effect=RuntimeError("network")):
                with self.assertRaisesRegex(RuntimeError, "network"):
                    worker.prepare_sana(model)
            self.assertFalse((self.cache / ".cache" / "colab-video-sana" / worker._SANA_REVISION / model).exists())
        with self.mock_prepare():
            self.assertEqual(worker.prepare_sana(model).name, model)

    def test_rgb_output_and_prompt_are_isolated(self):
        prompt = '--hw 1:1 <split> ../../evil\n${ignored} "literal"'
        specs = {"sana-video-2.0": (1280, 736, 81, 16, 4), "sana-video-2.5": (1344, 768, 120, 24, 8)}
        self.assertEqual(worker._SANA_MODELS, specs)
        for model, (_, _, count, fps, steps) in specs.items():
            with self.subTest(model=model):
                with self.mock_prepare():
                    root = worker.prepare_sana(model)
                with patch.dict(worker._SANA_MODELS, {model: (2, 1, count, fps, steps)}):
                    def render(operation, actual_model, prepared, work, data):
                        self.assertEqual((operation, actual_model, prepared), ("generate", model, root))
                        self.assertEqual(json.loads(data), {"prompt": prompt, "seed": 9})
                        (work / "frames.rgb").write_bytes(bytes([255, 97, 12] * 2 * count))

                    with patch.object(worker, "_sana_run", side_effect=render):
                        frames = worker.generate_sana(root, model, prompt, 9)
                    self.assertEqual(len(frames), count)
                    self.assertEqual((frames[0].mode, frames[0].size), ("RGB", (2, 1)))
                    self.assertEqual(frames[-1].getpixel((1, 0)), (255, 97, 12))

    def test_rejects_invalid_call_and_truncated_output(self):
        model = "sana-video-2.5"
        with self.mock_prepare():
            root = worker.prepare_sana(model)
        with patch.object(worker, "_sana_run") as run:
            for model_id, prompt, seed in [("../sana", "valid", 0), (model, " ", 0), (model, "valid", True)]:
                with self.subTest(model=model_id, prompt=prompt, seed=seed):
                    with self.assertRaises(ValueError):
                        worker.generate_sana(root, model_id, prompt, seed)
            run.assert_not_called()

        def render(operation, model, root, work, data):
            (work / "frames.rgb").write_bytes(b"short")

        with patch.object(worker, "_sana_run", side_effect=render):
            with self.assertRaisesRegex(RuntimeError, "RGB frame count or size"):
                worker.generate_sana(root, model, "valid", 0)

    def test_subprocess_invocation_is_bounded_and_passes_prompt_on_stdin(self):
        payload = b'{"prompt":"--option=/untrusted","seed":3}'
        with patch.object(worker.subprocess, "Popen") as popen, patch.object(worker.os, "killpg") as kill:
            process = popen.return_value.__enter__.return_value
            process.pid = 123
            process.communicate.side_effect = subprocess.TimeoutExpired("python", 1)
            with self.assertRaisesRegex(RuntimeError, "timed out"):
                worker._sana_run("generate", "sana-video-2.0", self.cache, self.cache, payload)
        command = popen.call_args.args[0]
        self.assertNotIn("--option=/untrusted", " ".join(command))
        self.assertEqual(popen.call_args.kwargs["env"]["HF_HUB_OFFLINE"], "1")
        self.assertTrue(popen.call_args.kwargs["start_new_session"])
        process.communicate.assert_called_once_with(payload, timeout=worker._SANA_INFERENCE_TIMEOUT)
        kill.assert_called_once_with(123, worker.signal.SIGKILL)

    def test_source_archive_checksum_mismatch_fails_closed(self):
        with patch.object(worker.urllib.request, "urlopen", return_value=io.BytesIO(b"invalid archive")):
            with self.assertRaisesRegex(RuntimeError, "checksum mismatch"):
                worker._sana_download_source(self.cache)


if __name__ == "__main__":
    unittest.main()
