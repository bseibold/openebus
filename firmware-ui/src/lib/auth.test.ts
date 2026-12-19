import { describe, expect, it } from "vitest";
import {
  Hmac,
  Pbkdf2,
  changeMac,
  derive,
  hex,
  hmac,
  loginProof,
  pbkdf2,
  sealKey,
  sha256,
  sha256i,
  unhex,
  validatePassword,
} from "./auth";

const enc = (s: string) => new TextEncoder().encode(s);
const fill = (n: number, b: number) => new Uint8Array(n).fill(b);

describe("auth", () => {
  it("sha256", () => {
    expect(hex(sha256(enc("abc")))).toBe("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    expect(hex(sha256(enc("")))).toBe("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    const long = enc("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
    expect(hex(sha256(long))).toBe("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
  });

  it("hmac rfc4231", () => {
    expect(hex(hmac(enc("Jefe"), enc("what do ya want "), enc("for nothing?")))).toBe(
      "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
    );
    expect(hex(hmac(fill(131, 0xaa), enc("Test Using Larger Than Block-Size Key - Hash Key First")))).toBe(
      "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
    );
    const h = new Hmac(enc("Jefe"));
    expect(hex(h.mac(enc("what do ya want for nothing?")))).toBe(
      hex(h.mac(enc("what do ya want "), enc("for nothing?"))),
    );
  });

  it("pbkdf2 known values (RFC 7914)", async () => {
    expect(hex(await derive("pbkdf2", "passwd", enc("salt"), 1))).toBe(
      "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc",
    );
    expect(hex(await derive("pbkdf2", "password", enc("salt"), 4096))).toBe(
      "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a",
    );
  });

  it("pbkdf2 in steps is the same", async () => {
    const whole = await pbkdf2("password", enc("salt"), 1000);
    expect(hex(await pbkdf2("password", enc("salt"), 1000, 7))).toBe(hex(whole));
    const p = new Pbkdf2(enc("x"), enc("y"), 1);
    expect(hex(p.step(0)!)).toBe(hex(await derive("pbkdf2", "x", enc("y"), 1)));
  });

  it("legacy scheme", async () => {
    const key = sha256i(fill(16, 7), "correct horse", 1000);
    expect(hex(key)).toBe("928a78ecb17efe3a5d603f9ab2f22f1199fe9ad7b8ab23239f4155359f23763b");
    expect(hex(await derive("sha256i", "correct horse", fill(16, 7), 1000))).toBe(hex(key));
    expect(hex(sha256i(fill(16, 7), "correct horsE", 1000))).not.toBe(hex(key));
  });

  it("change round trip", async () => {
    const old = await derive("pbkdf2", "old password", enc("s1"), 10);
    const neu = await derive("pbkdf2", "new password", enc("s2"), 10);
    const nonce = fill(16, 9);
    const sealed = sealKey(old, nonce, neu);
    expect(hex(sealed)).not.toBe(hex(neu));
    expect(hex(sealKey(old, nonce, sealed))).toBe(hex(neu));
    const mac = changeMac(old, nonce, 10, enc("s2"), sealed);
    expect(hex(mac)).not.toBe(hex(changeMac(old, nonce, 11, enc("s2"), sealed)));
    expect(hex(loginProof(old, nonce))).not.toBe(hex(loginProof(neu, nonce)));
  });

  it("hex", () => {
    expect(hex(new Uint8Array([0, 0xab, 0x10]))).toBe("00ab10");
    expect(unhex("00AB10")).toEqual(new Uint8Array([0, 0xab, 0x10]));
    expect(unhex("0")).toBeNull();
    expect(unhex("zz")).toBeNull();
  });

  it("password rules", () => {
    expect(validatePassword("short")).toBe("short");
    expect(validatePassword("12345678")).toBeNull();
    expect(validatePassword("ä".repeat(8))).toBeNull();
    expect(validatePassword("😀".repeat(64))).toBeNull();
    expect(validatePassword("😀".repeat(65))).toBe("long");
    expect(validatePassword("abcdefg\n")).toBe("control");
  });
});

describe.skipIf(!process.env.TIME_PBKDF2)("timing", () => {
  it("100000 iterations", async () => {
    const t0 = performance.now();
    await pbkdf2("password", enc("salt"), 100000);
    process.stderr.write(`PBKDF2 100000: ${Math.round(performance.now() - t0)} ms\n`);
  });
});
