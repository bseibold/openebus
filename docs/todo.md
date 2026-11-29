# To do

Open work items that are agreed or under discussion. Done items move into
the documentation of their area.

## MQTT over TLS: certificates

Current state ([standalone.md](standalone.md#tls)): one CA certificate,
pasted as PEM, stored in NVS (`oe_mqtt_ca`, DER); without one the
connection is encrypted but the broker is not verified; no date check.

1. **Self-signed broker certificates.** Pasting the broker's own
   self-signed certificate as "CA" should already work (the chain check sees
   a certificate signed by itself; the handshake signature uses the same
   key): pinning without extra code. To do: test it on an adapter, and fix the
   UI hint (`mqtt.ca_hint`), which says "not the broker's own certificate".
2. **Built-in Let's Encrypt roots** (ISRG Root X1 and X2, about 2 KB of
   flash), for the Home Assistant Mosquitto add-on with a Let's Encrypt
   certificate and hosted brokers using Let's Encrypt. The setting becomes a
   choice: *public CA (built-in)* (default with TLS), *own certificate*
   (own CA or the broker's self-signed certificate), *don't verify*
   (encrypted only, with the warning). Needs the verifier to try each
   built-in root (or pick the one matching the issuer). X2 needs P-384. No
   full root store (Mozilla's ~150 roots ≈ 200 KB, and not updatable without
   a firmware update).
3. **Date checks via SNTP** (later, with polling or logging work): SNTP over
   UDP, also gives the log real timestamps. Without a time, skip the date
   check instead of failing (MQTT would break wherever NTP is blocked).

Not planned unless needed:

- Client certificates (mutual TLS; embedded-tls can sign with P-256), for
  AWS IoT-style brokers.
- Revocation checks (not feasible on the device).
- IP SANs (the name check is skipped for an IP address as host; matching IP
  SANs means parsing more of the certificate ourselves).
- Verifying the update server's certificate (the image signature
  authenticates updates).

Untested so far:

- The host name check (the test host's DNS name resolved to a stale address
  first).
- The eBUS driver under bus traffic during a 5.5 s handshake (the test board had
  no bus; the driver runs in the interrupt executor since the TLS work).

## Size and memory

- If flash runs short: P-384 (~85 KB) is the first candidate to drop (loses
  Let's Encrypt ECDSA chains and ISRG Root X2); the definitions table could
  use a string pool (~-17 KB, see [standalone.md](standalone.md)).
- Measure the actual main stack use (stack painting): the `.stack` region is
  90 KB, and what it does not need could go to the heap.

## Standalone adapter

- **Polling** (step 3): the read list as a setting; requests into the bus
  driver's queue, paced as the daemon's poll plugin; the scheduling shared
  with it.
