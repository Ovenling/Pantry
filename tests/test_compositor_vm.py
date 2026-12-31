"""VM input pacing must wait for GUI rendering, not transfer-seat delivery."""
import unittest
import errno
from pathlib import Path
import tempfile
import threading
import time
from types import SimpleNamespace
from unittest.mock import patch

import compositor_vm as vm


SETUP = '''
[10:00:00] -> wl_seat#9.get_keyboard(new id wl_keyboard#20)
[10:00:00] -> wl_data_device_manager#30.get_data_device(new id wl_data_device#33, wl_seat#32)
[10:00:00] -> wl_seat#32.get_keyboard(new id wl_keyboard#34)
[10:00:00] -> wl_compositor#3.create_surface(new id wl_surface#37)
[10:00:00] -> xdg_wm_base#14.get_xdg_surface(new id xdg_surface#39, wl_surface#37)
[10:00:00] -> xdg_surface#39.get_toplevel(new id xdg_toplevel#36)
[10:00:00] -> xdg_toplevel#36.set_app_id("ing.ovenl.pantry")
[10:00:00] -> xdg_toplevel#36.set_title("Pantry · Source")
'''
FOCUS = 'wl_keyboard#20.enter(112, wl_surface#37, array[0])\n'
PRESS = 'wl_keyboard#20.key(120, 76569, 106, 1)\n'
RELEASE = 'wl_keyboard#20.key(121, 76570, 106, 0)\n'
FRAME = ' -> wl_surface#37.attach(wl_buffer#98, 0, 0)\n -> wl_surface#37.commit()\n'


class GuiKeyFence(unittest.TestCase):
    def test_waits_for_gui_focus_on_the_named_surface(self):
        # Transfer focus and stale GUI focus must not start a key fence.
        trace = SETUP + 'wl_keyboard#34.enter(112, wl_surface#37, array[0])\n'
        trace += 'wl_keyboard#20.enter(111, wl_surface#88, array[0])\n'
        self.assertIsNone(vm.gui_key_target(trace, 'Pantry · Source', 'ing.ovenl.pantry'))
        self.assertEqual(vm.gui_key_target(trace + FOCUS, 'Pantry · Source', 'ing.ovenl.pantry'), (20, 37))
        self.assertIsNone(vm.gui_key_target(trace + FOCUS, 'Other shelf', 'ing.ovenl.pantry'))

    def test_destruction_and_reused_ids_do_not_keep_old_titles(self):
        trace = SETUP + FOCUS + ' -> xdg_toplevel#36.destroy()\n'
        self.assertIsNone(vm.gui_key_target(trace, 'Pantry · Source', 'ing.ovenl.pantry'))
        trace += SETUP.replace('Pantry · Source', 'Pantry · Target') + FOCUS
        self.assertIsNone(vm.gui_key_target(trace, 'Pantry · Source', 'ing.ovenl.pantry'))
        self.assertEqual(vm.gui_key_target(trace, 'Pantry · Target', 'ing.ovenl.pantry'), (20, 37))

    def test_requires_gui_release_then_new_buffer_commit(self):
        # The reported failure had transfer events and old frames before GUI input.
        trace = 'wl_keyboard#34.key(121, 76570, 106, 0)\n' + FRAME
        self.assertFalse(vm.key_frame_complete(trace, (20, 37), 106))
        trace += PRESS + RELEASE
        self.assertFalse(vm.key_frame_complete(trace, (20, 37), 106))
        self.assertFalse(vm.key_frame_complete(trace + ' -> wl_surface#37.commit()\n', (20, 37), 106))
        self.assertFalse(vm.key_frame_complete(trace + FRAME.replace('#37', '#88'), (20, 37), 106))
        self.assertTrue(vm.key_frame_complete(trace + FRAME, (20, 37), 106))

    def test_other_key_or_a_frame_before_release_cannot_complete(self):
        self.assertFalse(vm.key_frame_complete(PRESS + FRAME + RELEASE, (20, 37), 106))
        self.assertFalse(vm.key_frame_complete(PRESS + RELEASE + FRAME, (20, 37), 102))
        self.assertFalse(vm.key_frame_complete(RELEASE + FRAME, (20, 37), 106))

    def test_close_can_destroy_or_unmap_without_a_release_or_frame(self):
        press = 'wl_keyboard#20.key(140, 78000, 1, 1)\n'
        for terminal in (' -> wl_surface#37.destroy()\n',
                         ' -> wl_surface#37.attach(nil, 0, 0)\n -> wl_surface#37.commit()\n'):
            self.assertFalse(vm.key_frame_complete(terminal, (20, 37), 1, closing=True))
            self.assertTrue(vm.key_frame_complete(press + terminal, (20, 37), 1, closing=True))
            self.assertFalse(vm.key_frame_complete(press + terminal, (20, 37), 1))

    def test_compositor_close_shortcut_need_not_reach_the_gui_keyboard(self):
        # Alt-F4 can be intercepted by the compositor itself.
        self.assertTrue(vm.key_frame_complete(' -> wl_surface#37.destroy()\n',
                                              (20, 37), 62, closing=True))

    def test_at_style_ids_and_partial_lines(self):
        self.assertEqual(vm.gui_key_target((SETUP + FOCUS).replace('#', '@'),
                                          'Pantry · Source', 'ing.ovenl.pantry'), (20, 37))
        partial = (PRESS + RELEASE + FRAME).replace('#', '@').removesuffix('\n')
        self.assertFalse(vm.key_frame_complete(partial, (20, 37), 106))
        self.assertTrue(vm.key_frame_complete(partial + '\n', (20, 37), 106))


class GuestKeyPacing(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.session = vm.GuestSession.__new__(vm.GuestSession)
        self.session.report = Path(self.temporary.name)
        self.session.critical = []
        self.session.KEY_FENCE_TIMEOUT = .15
        self.process = SimpleNamespace(pid=101)
        self.focus = dict(pid=101, app='ing.ovenl.pantry', title='Pantry · Source', focused=True)
        self.session.windows = lambda: [self.focus]
        with patch.object(vm.Session, 'launch', return_value=self.process):
            self.session.launch(['pantry', '--daemon'], 'daemon')
        self.log = self.session.report / 'daemon.log'
        self.log.write_text(SETUP + FOCUS)

    def test_delayed_gui_focus_precedes_injection_and_frame_completes(self):
        self.log.write_text(SETUP)
        def enter():
            time.sleep(.02)
            with self.log.open('a') as out:
                out.write(FOCUS)
        thread = threading.Thread(target=enter)
        thread.start()
        self.addCleanup(thread.join)
        def input_key(*args, **kwargs):
            self.assertIn(FOCUS, self.log.read_text())
            with self.log.open('a') as out:
                out.write(PRESS + RELEASE + FRAME)
        with patch.object(vm.Session, 'key', input_key):
            self.session.key('Right')

    def test_foreign_focus_does_not_wait_for_a_pantry_frame(self):
        self.focus['pid'] = 202
        self.log.unlink()
        with patch.object(vm.Session, 'key', return_value=None):
            self.session.key('Right')

    def test_missing_post_input_frame_times_out_instead_of_using_an_old_frame(self):
        self.log.write_text(SETUP + FOCUS + PRESS + RELEASE + FRAME)
        with patch.object(vm.Session, 'key', return_value=None):
            with self.assertRaisesRegex(AssertionError, 'frame'):
                self.session.key('Right')

    def test_restarted_daemon_uses_its_own_trace_and_escape_can_destroy(self):
        self.focus['pid'] = 303
        with patch.object(vm.Session, 'launch', return_value=SimpleNamespace(pid=303)):
            self.session.launch(['pantry', '--daemon'], 'restarted')
        restarted = self.session.report / 'restarted.log'
        restarted.write_text(SETUP + FOCUS)
        self.log.unlink()
        def input_key(*args, **kwargs):
            with restarted.open('a') as out:
                out.write('wl_keyboard#20.key(140, 78000, 1, 1)\n -> wl_surface#37.destroy()\n')
        with patch.object(vm.Session, 'key', input_key):
            self.session.key('Escape')


class GuestReportIsolation(unittest.TestCase):
    def test_live_trace_stays_local_then_closed_report_is_exported(self):
        with tempfile.TemporaryDirectory() as temporary:
            export = Path(temporary) / 'export'

            def qualify(name, report, *args, **kwargs):
                report.mkdir()
                trace = report / 'daemon.log'
                trace.write_text(SETUP + FOCUS)
                # Model the observed 9p error while reading a growing shared log.
                if report == export:
                    raise OSError(errno.ENODATA, 'No data available')
                self.assertEqual(trace.read_text(), SETUP + FOCUS)
                (report / 'result.json').write_text('{"status":"passed"}')
                return {'status': 'passed'}

            with patch('compositors.qualify', qualify):
                result = vm.qualify_guest(export, Path('pantry'), Path('input_driver'), 'glow')
            self.assertEqual(result, {'status': 'passed'})
            self.assertEqual((export / 'daemon.log').read_text(), SETUP + FOCUS)
            self.assertEqual((export / 'result.json').read_text(), '{"status":"passed"}')

    def test_partial_evidence_is_exported_when_qualification_raises(self):
        with tempfile.TemporaryDirectory() as temporary:
            export = Path(temporary) / 'export'

            def qualify(name, report, *args, **kwargs):
                report.mkdir()
                (report / 'daemon.log').write_text('partial trace\n')
                raise ValueError('fixture failed')

            with patch('compositors.qualify', qualify):
                with self.assertRaisesRegex(ValueError, 'fixture failed'):
                    vm.qualify_guest(export, Path('pantry'), Path('input_driver'), 'cpu')
            self.assertEqual((export / 'daemon.log').read_text(), 'partial trace\n')


if __name__ == '__main__':
    unittest.main()
