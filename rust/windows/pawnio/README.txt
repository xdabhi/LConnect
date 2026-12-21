PawnIO modules used by LConnect on Windows
==========================================

AMDFamily17.bin  reads the AMD Ryzen CPU temperature register (SMN 0x59800)
SmbusPIIX4.bin   reads the DDR5 modules' temperature sensors on the AMD chipset's SMBus

These are the signed modules from the PawnIO.Modules 0.2.11 release, unchanged:
  https://github.com/namazso/PawnIO.Modules/releases/tag/0.2.11
(the same files LibreHardwareMonitor ships). They are licensed under the
GNU Lesser General Public License 2.1 (LICENSE-LGPL-2.1.txt); their source code
is in that repository.

SHA-256
  dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91  AMDFamily17.bin
  91f9b4b1c39e3d399ce48477a89d8f6bd3e58a2241064a4daec3a1513dff56e5  SmbusPIIX4.bin

They run inside the PawnIO driver (https://pawnio.eu), which LConnect doesn't
install; OpenRGB installs it. Only programs running as administrator can use it.
