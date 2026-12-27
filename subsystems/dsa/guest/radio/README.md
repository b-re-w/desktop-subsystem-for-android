# guest/radio

`dsa-radio` is the guest's radio HAL (`android.hardware.radio`, version 4). It lends Android's
telephony the text messages of the host computer's cellular modem. It reaches the host through
`dsa-channeld`'s binder service with the client the other HALs share
(`subsystems/dsa/guest/channel_link/`).

It runs only in a boot the host gives a SIM: its service is `disabled`, and `dsa-cellular.rc`
enables it on `ro.boot.dsa.cellular=on`. In any other boot there is no process of it.

## What it serves

| Interface | What it is for |
|---|---|
| `IRadioConfig/default` | one modem with one SIM |
| `IRadioModem/slot1` | whether the radio is on, and what names the modem |
| `IRadioSim/slot1` | the SIM's state, and the few files whose contents the host knows |
| `IRadioNetwork/slot1` | the network the modem is on, and how well it is heard |
| `IRadioMessaging/slot1` | the messages |

There is no voice, data or IMS interface. The guest's data goes the way of the host's own
connection. The network is reported as Android's voice registration, which messages need, and the
data registration as none, so Android sets up no data connection.

## How a message goes

1. The HAL tells the host that it listens. The host answers with what its modem is like, and then
   hands over the messages that wait, one at a time. What comes before that answer was for a HAL
   before this one and is passed over.
2. A message goes to Android's telephony, which says that it has it or has no room for it. The host
   hears the answer, and gives the message to a later HAL if none came. While Android's radio is
   off, as in airplane mode, the message waits here.
3. A message an app sends goes to the host once. Its end is the host's word, or a failure when the
   host or `dsa-channeld` goes away. It is never `SMS_SEND_FAIL_RETRY`, which makes Android send
   the message again by itself.

`dsa-channeld` gives the host's word about the modem to this HAL alone, which the kernel names by
its domain (`hal_radio_default`), and takes messages to send from no other process.

Nothing here waits on a timer or asks for anything again: the host's messages and Android's calls
are the only things that move it. A number, a text, or what names the SIM or its user is never
logged.

## Building and testing

- `build.sh [scratch] [out]` fetches the pinned AIDL definitions, binder headers and protobuf
  runtime (`fetch.sh`) and builds the program with the NDK.
- `test.sh` builds and runs the rules on the build machine: the messages against the protocol
  vectors, what crosses and when, and the SIM's files.

`make-image.py --radio-hal <file>` installs it with its init script, VINTF fragment and label.

AOSP's `libminradio` answers the same calls and showed what Android's telephony needs of a radio
HAL without calls. Its code is not used: it repeats its indications on a timer, writes the SIM's
answers into the log, and ends the process on a command to the SIM that it does not know.
