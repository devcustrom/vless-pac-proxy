import unittest

from proxy.utils import ws_domains


class WsDomainsTest(unittest.TestCase):
    def test_plain_dc_uses_regular_endpoint(self):
        self.assertEqual(ws_domains(2, False), ["kws2.web.telegram.org"])
        self.assertEqual(ws_domains(203, False), ["kws2.web.telegram.org"])

    def test_media_dcs_prefer_regular_endpoint(self):
        # Regular kws relays media; kws*-1 is only a handshake fallback.
        self.assertEqual(
            ws_domains(2, True),
            ["kws2.web.telegram.org", "kws2-1.web.telegram.org"],
        )
        self.assertEqual(
            ws_domains(4, True),
            ["kws4.web.telegram.org", "kws4-1.web.telegram.org"],
        )
        self.assertEqual(
            ws_domains(203, True),
            ["kws2.web.telegram.org", "kws2-1.web.telegram.org"],
        )


if __name__ == "__main__":
    unittest.main()
