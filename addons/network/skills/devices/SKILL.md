---
description: how to talk to lights, plugs and other devices on the user's network. Read it before using the network tools.
---
# Devices on the network

1. `find_devices` says what's there. Work out which one the user means, and ask if it isn't clear.
2. Try the smallest thing first, such as asking for its state.
3. Remember what worked: which device is which, its address and what it speaks. Addresses can change, so look again if one stops answering.

Only change what the user asked about. Leave routers, printers, locks and other people's devices alone unless they name one.

If what you need isn't here, find out from the maker's documentation or ask the user. Don't guess at commands: some devices keep what they're sent.

## Govee lights
The user turns on **LAN Control** for each light in the Govee Home app (the light's settings). Not every model has it.

`send_message` over udp, to port 4003 of the light. Nothing comes back, except from `devStatus`, which answers on port 4002, so give `listen_port` 4002.
- `{"msg":{"cmd":"turn","data":{"value":1}}}` (0 is off)
- `{"msg":{"cmd":"brightness","data":{"value":40}}}` (1 to 100)
- `{"msg":{"cmd":"colorwc","data":{"color":{"r":255,"g":120,"b":40},"colorTemInKelvin":0}}}`
- White: the same with `colorTemInKelvin` from 2000 to 9000 and the colour all 0. It really is spelled that way.
- `{"msg":{"cmd":"devStatus","data":{}}}`

## WLED
`send_http`, POST to `http://ADDRESS/json/state`: `{"on":true,"bri":128,"seg":[{"col":[[255,120,40]]}]}`. GET the same address for its state.

## Philips Hue
Goes through the bridge. The first time, ask the user to press the button on it, then within 30 seconds POST `{"devicetype":"chameleon#agent"}` to `http://BRIDGE/api`. Remember the `username` it gives: it's a key, so don't share it.
- GET `http://BRIDGE/api/KEY/lights`
- PUT `http://BRIDGE/api/KEY/lights/1/state`: `{"on":true,"bri":200,"hue":8000,"sat":200}`

## WiZ
udp, port 38899: `{"method":"setPilot","params":{"state":true,"r":255,"g":120,"b":40,"dimming":50}}`. `{"method":"getPilot","params":{}}` asks for its state.

## Yeelight
The user turns on **LAN Control** in its app. tcp, port 55443, and each message ends with `\r\n`: `{"id":1,"method":"set_power","params":["on","smooth",500]}`. Also `set_bright` with `[50]`.

## Shelly
GET `http://ADDRESS/rpc/Switch.Set?id=0&on=true`, or `/relay/0?turn=on` on the first generation.

## Tasmota
GET `http://ADDRESS/cm?cmnd=Power%20On`

## Home Assistant
If they have it, it can control everything it knows about. It needs a long-lived access token from the user's profile page there. Then `send_http` with the header `Authorization: Bearer TOKEN`: GET `/api/states`, or POST `/api/services/light/turn_on` with `{"entity_id":"light.desk"}`.
