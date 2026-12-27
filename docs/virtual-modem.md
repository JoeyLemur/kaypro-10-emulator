# Dial TCP BBSes from CP/M

The SDL3 frontend attaches a virtual Hayes modem to the Kaypro 10's
**Serial Data/Modem** port. Click **Modem** and choose
**Raw TCP** or **Telnet** to match the BBS. The GUI remembers that choice.
Use the same control to hang up, disable the modem, or change protocols.
Changing protocols ends the current call. When the modem is disabled, the
GUI discards completed output on this connector. A frame that began before
the modem was enabled or the protocol changed belongs to the previous
endpoint and is discarded at completion.

In a CP/M communications program, select the Kaypro 10 Serial Data port
and start with 1200 baud, eight data bits, no parity, and one stop bit.
The modem follows the baud rate and framing programmed by the guest. In
the terminal, enter each command with Return.

```text
AT
ATDTbbs.example:2323
```

Replace `bbs.example:2323` with the BBS host and port. The default port is
23. Hostnames, IPv4 addresses, and bracketed IPv6 addresses such as
`[::1]:2323` work. `CONNECT` marks the switch to data mode. **Raw TCP**
passes data bytes directly. **Telnet** handles binary, echo, and suppress
go-ahead negotiation, along with Telnet command and newline framing.
In NVT mode, outbound CRLF stays together and a bare CR is sent as CR NUL
after a short wait based on the programmed serial rate and emulated clock.
[Telnet protocol](https://datatracker.ietf.org/doc/html/rfc854) · [Binary transmission](https://www.rfc-editor.org/info/rfc856/)

To return to command mode, pause sending for one second, type `+++` without
Return, and wait one more second for `OK`. The modem measures silence
between emulated serial frames, so a host stall or time spent in a file
picker does not complete the guard interval. Use `ATO` to resume the
session or `ATH` to hang up. The toolbar changes from **Modem Online** to
**Modem Command** while the TCP call stays open.
[Hayes command mode and guard time](https://www.bitsavers.org/pdf/hayes/Hayes_44-012_Technical_Reference_For_Hayes_Modem_Users_1993.pdf#page=64)

The modem consumes a prompt LF after the dial command's CR across TCP
connection completion. Input other than line feed cancels a dial that is
still pending. The dial timeout runs even while CTS is low. If TCP connects
first, `CONNECT` waits for any queued serial input to drain. A successful
result waiting when the GUI resumes is delivered even if the deadline
passed while the GUI was paused.
A failed dial or a socket error reports `NO CARRIER`.
Hanging up cancels further connection attempts for that dial. A resolver or
TCP connection attempt already in progress can take time to return. If all
four dial workers are still busy when you redial, the modem reports
`NO CARRIER` until a worker becomes available.
If the peer shuts down its sending side, the modem keeps carrier and
continues to deliver guest output. A clean peer close can therefore appear
online until a socket error or an explicit hang-up.
[TCP half-closed connections](https://www.rfc-editor.org/rfc/rfc9293.html#section-3.6.1)

The modem deasserts CTS when TCP output or command replies back up. The GUI
can retain up to 8,192 completed guest transmit frames while waiting for
room. If the guest continues beyond that limit, the modem discards the
interrupted input and ends any active or pending call with `NO CARRIER`
when result codes are enabled. Press Return to end the interrupted command
line before issuing a fresh command.

| Commands | Effect |
| --- | --- |
| `AT`, `ATD`, `ATDT`, `ATDP`, `ATH0`, `ATO0` | Check the modem, dial a TCP address, hang up, or resume data mode. |
| `ATE0/1`, `ATQ0/1`, `ATV0/1` | Control command echo, result suppression, and numeric or text results. |
| `ATX0` through `ATX4` | Select basic or baud-qualified text `CONNECT` results. |
| `AT&C0/1`, `AT&D0/2` | Force carrier or follow the TCP connection. Ignore DTR or hang up when it drops. |
| `ATS0=0`, `ATS2`, `ATS7`, `ATS12` | Disable auto-answer, set the escape byte, set the dial timeout in seconds, or set the escape guard in 20 ms units. Use `?` to read a register or `=n` to set it. |
| `ATM0` through `ATM3`, `ATL0` through `ATL3` | Accept speaker setup commands. |
| `ATZ0`, `AT&F0` | Restore the virtual modem defaults. `ATZ0` also hangs up. |

The virtual modem originates calls. The Serial Printer and parallel printer
keep their own capture controls.

## Connection check

On macOS, a polling terminal running in CP/M at 1200 baud, 8N1 dialed a
loopback TCP server using `81-302.u42` with Raw TCP and `81-478.u42` with
Telnet. Both sessions received the welcome text, exchanged two messages,
entered command mode with `+++`, resumed with `ATO`, and closed with `ATH`.
The Telnet server verified the option replies and both servers observed
TCP EOF after hang-up. The GUI tests used automated mode selection and
confirmed the saved mode in the emulator's settings.

In a later native macOS check with the same ROMs and protocols, the
loopback server acknowledged the first message and shut down its sending
side. CP/M entered command mode, resumed with `ATO`, sent a second
message successfully, and then closed the connection with `ATH`.

The modem regression tests bind ephemeral ports on IPv4 loopback. Run them
explicitly where the test process can open loopback sockets.

```sh
cargo test --locked --features gui --bin kayproemu frontend::modem::tests:: -- --ignored
```
