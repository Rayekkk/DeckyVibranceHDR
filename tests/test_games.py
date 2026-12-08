# SPDX-License-Identifier: BSD-3-Clause
# Copyright (c) 2026 Rayek
# https://github.com/Rayekkk/DeckyVibranceHDR

"""Per-game settings: switching on a game's start and end, saving, loading and forgetting."""

from _fixtures import PluginCase, PluginTest  # installs the decky stand-in first
import vibrance_control as M

GAME = "1245620"


def atom_for(saturation):
    return M.vibrance_effects.sdr_split(saturation)[0]


class Switching(PluginCase):
    async def own_game(self, sdr=1.8):
        """Everyday SDR 1.4; the game gets its own settings and moves SDR to *sdr*."""
        await self.plugin.set_sdr_enabled(True, 1.4)
        await self.plugin.set_game(GAME, "Elden Ring")
        await self.plugin.set_own_settings(True, GAME)
        await self.plugin.set_sdr_saturation(sdr)
        await self.drain()

    async def test_a_game_gets_its_own_values_and_leaving_it_brings_back_the_everyday_ones(self):
        await self.own_game()
        self.assertEqual(self.live_sdr, atom_for(1.8))
        await self.plugin.set_game("", "")
        await self.drain()
        self.assertEqual(M.state.public["sdr_saturation"], 1.4)
        self.assertEqual(M.state.public["scope"], "")
        self.assertEqual(self.live_sdr, atom_for(1.4))
        await self.plugin.set_game(GAME, "Elden Ring")
        await self.drain()
        self.assertEqual((M.state.public["scope"], M.state.public["sdr_saturation"]), (GAME, 1.8))
        self.assertEqual(self.live_sdr, atom_for(1.8))

    async def test_a_game_without_its_own_settings_changes_nothing(self):
        await self.plugin.set_sdr_enabled(True, 1.4)
        await self.drain()
        writes = self.float_writer.call_count
        state = await self.plugin.set_game("730", "Counter-Strike 2")
        self.assertEqual((state["scope"], state["game"]), ("", {"appid": "730", "name": "Counter-Strike 2"}))
        self.assertEqual(self.float_writer.call_count, writes)

    async def test_turning_own_settings_on_starts_from_the_values_on_screen(self):
        await self.plugin.set_sdr_enabled(True, 1.4)
        await self.plugin.set_game(GAME, "Elden Ring")
        state = await self.plugin.set_own_settings(True, GAME)
        self.assertEqual((state["scope"], state["games"], state["sdr_saturation"]), (GAME, {GAME: "Elden Ring"}, 1.4))

    async def test_turning_them_off_deletes_them_and_restores_the_everyday_values(self):
        await self.own_game()
        state = await self.plugin.set_own_settings(False, GAME)
        await self.drain()
        self.assertEqual((state["scope"], state["games"], state["sdr_saturation"]), ("", {}, 1.4))
        self.assertEqual(self.live_sdr, atom_for(1.4))

    async def test_a_game_switching_sdr_off_releases_it_and_back_on_restores_it(self):
        await self.plugin.set_sdr_enabled(True, 1.4)
        await self.plugin.set_game(GAME, "Elden Ring")
        await self.plugin.set_own_settings(True, GAME)
        await self.plugin.set_sdr_enabled(False)
        await self.drain()
        self.assertEqual(self.live_sdr, 0.8)  # what the atom held before SDR went on
        await self.plugin.set_game("", "")
        await self.drain()
        self.assertTrue(M.state.public["sdr_enabled"])
        self.assertEqual(self.live_sdr, atom_for(1.4))

    async def test_a_switch_leaves_an_unchanged_half_alone(self):
        """A LUT build costs a third of a second: a game differing only in SDR keeps the HDR look as it is."""
        await self.plugin.set_hdr_enabled(True, 1.3)
        await self.own_game()
        builds, writes = self.builder.call_count, self.string_writer.call_count
        await self.plugin.set_game("", "")
        await self.drain()
        self.assertEqual(self.live_sdr, atom_for(1.4))
        self.assertEqual((self.builder.call_count, self.string_writer.call_count), (builds, writes))

    async def test_forgetting_the_running_game_brings_back_the_everyday_values(self):
        await self.own_game()
        state = await self.plugin.forget_game(GAME)
        await self.drain()
        self.assertEqual((state["scope"], state["games"], state["sdr_saturation"]), ("", {}, 1.4))

    async def test_docked_the_values_switch_but_nothing_is_written(self):
        await self.own_game()
        M.state.public["external_display"] = True
        writes = self.float_writer.call_count
        await self.plugin.set_game("", "")
        await self.drain()
        self.assertEqual(M.state.public["sdr_saturation"], 1.4)
        self.assertEqual(self.float_writer.call_count, writes)

    async def test_refusals(self):
        for call in (self.plugin.set_game("12x", ""), self.plugin.set_game(730, ""),
                     self.plugin.set_own_settings(True, GAME), self.plugin.forget_game(GAME),
                     self.plugin.forget_game(["list"])):
            with self.subTest(call=call), self.assertRaises(M.Refused):
                await call
        await self.plugin.set_game(GAME, "Elden Ring")
        with self.assertRaises(M.Refused):  # the game changed since the panel showed it
            await self.plugin.set_own_settings(True, "730")

    async def test_saved_file_keeps_the_everyday_values_on_top_and_each_game_under_games(self):
        await self.own_game()
        values = M._settings_values()
        self.assertEqual(values["sdr_saturation"], 1.4)
        self.assertEqual(values["games"][GAME]["sdr_saturation"], 1.8)
        self.assertEqual(values["games"][GAME]["name"], "Elden Ring")
        self.assertEqual(M.Controller._save.call_args.args[0], values)


class Saved(PluginTest):
    def test_without_games_the_file_keeps_its_old_shape(self):
        M.vibrance_settings.saved.clear()
        self.assertNotIn("games", M._settings_values())

    def test_the_last_forgotten_game_is_written_as_none(self):
        M.vibrance_settings.saved["games"] = {GAME: {"name": "x"}}
        self.assertEqual(M._settings_values()["games"], {})

    def test_damaged_entries_are_dropped_and_damaged_fields_get_defaults(self):
        M.vibrance_settings.saved["games"] = {
            GAME: {"name": "  Elden \n Ring ", "sdr_enabled": True, "sdr_saturation": "x", "hdr_saturation": 9},
            "abc": {"name": "bad id"}, "730": "not an object", "440": {}}
        games = M._saved_games()
        self.assertEqual(set(games), {GAME, "440"})
        self.assertEqual(games[GAME], {"name": "Elden Ring", "sdr_enabled": True, "hdr_enabled": False,
                                       "sdr_saturation": 1.0, "hdr_saturation": M.HDR_MAX})
        self.assertEqual(games["440"]["name"], "App 440")

    def test_a_damaged_games_field_means_no_games(self):
        M.vibrance_settings.saved["games"] = [1, 2]
        self.assertEqual(M._saved_games(), {})
