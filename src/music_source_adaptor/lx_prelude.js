(function () {
  'use strict';

  var EVENT_NAMES = {
    request: 'request',
    inited: 'inited',
    updateAlert: 'updateAlert',
    showConfigView: 'showConfigView'
  };

  // ---------------- 定时器 ----------------
  var timers = new Map();
  var timerSeq = 0;

  function setTimeoutImpl(fn, delay) {
    if (typeof fn !== 'function') return 0;
    var args = Array.prototype.slice.call(arguments, 2);
    var id = ++timerSeq;
    timers.set(id, {
      fn: fn,
      args: args,
      due: Date.now() + Math.max(0, Number(delay) || 0),
      interval: false,
      delay: 0
    });
    return id;
  }

  function setIntervalImpl(fn, delay) {
    if (typeof fn !== 'function') return 0;
    var args = Array.prototype.slice.call(arguments, 2);
    var period = Math.max(1, Number(delay) || 0);
    var id = ++timerSeq;
    timers.set(id, {
      fn: fn,
      args: args,
      due: Date.now() + period,
      interval: true,
      delay: period
    });
    return id;
  }

  function clearTimer(id) {
    timers.delete(Number(id));
  }

  globalThis.setTimeout = setTimeoutImpl;
  globalThis.clearTimeout = clearTimer;
  globalThis.setInterval = setIntervalImpl;
  globalThis.clearInterval = clearTimer;

  globalThis.__lxRunDueTimers = function () {
    var now = Date.now();
    var due = [];
    timers.forEach(function (timer, id) {
      if (timer.due <= now) due.push(id);
    });
    due.sort(function (a, b) { return a - b; });
    for (var i = 0; i < due.length; i++) {
      var timer = timers.get(due[i]);
      if (!timer) continue;
      if (timer.interval) {
        timer.due = now + timer.delay;
      } else {
        timers.delete(due[i]);
      }
      try {
        timer.fn.apply(undefined, timer.args);
      } catch (error) {
        // 定时器回调抛错不应中断宿主事件循环。
      }
    }
    return due.length;
  };

  globalThis.__lxNextTimerDelay = function () {
    var now = Date.now();
    var min = -1;
    timers.forEach(function (timer) {
      var delay = Math.max(0, timer.due - now);
      if (min < 0 || delay < min) min = delay;
    });
    return min;
  };

  globalThis.__lxClearTimers = function () {
    timers.clear();
  };

  // ---------------- UTF-8 / Base64 ----------------
  function utf8Encode(str) {
    var out = [];
    for (var i = 0; i < str.length; i++) {
      var code = str.charCodeAt(i);
      if (code < 0x80) {
        out.push(code);
      } else if (code < 0x800) {
        out.push(0xc0 | (code >> 6), 0x80 | (code & 0x3f));
      } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < str.length) {
        var next = str.charCodeAt(++i);
        var cp = 0x10000 + ((code - 0xd800) << 10) + (next - 0xdc00);
        out.push(
          0xf0 | (cp >> 18),
          0x80 | ((cp >> 12) & 0x3f),
          0x80 | ((cp >> 6) & 0x3f),
          0x80 | (cp & 0x3f)
        );
      } else {
        out.push(0xe0 | (code >> 12), 0x80 | ((code >> 6) & 0x3f), 0x80 | (code & 0x3f));
      }
    }
    return out;
  }

  function utf8Decode(bytes) {
    var out = '';
    var i = 0;
    while (i < bytes.length) {
      var b0 = bytes[i++];
      var cp;
      if (b0 < 0x80) {
        cp = b0;
      } else if ((b0 & 0xe0) === 0xc0) {
        cp = ((b0 & 0x1f) << 6) | (bytes[i++] & 0x3f);
      } else if ((b0 & 0xf0) === 0xe0) {
        cp = ((b0 & 0x0f) << 12) | ((bytes[i++] & 0x3f) << 6) | (bytes[i++] & 0x3f);
      } else {
        cp = ((b0 & 0x07) << 18) |
          ((bytes[i++] & 0x3f) << 12) |
          ((bytes[i++] & 0x3f) << 6) |
          (bytes[i++] & 0x3f);
      }
      if (cp <= 0xffff) {
        out += String.fromCharCode(cp);
      } else {
        cp -= 0x10000;
        out += String.fromCharCode(0xd800 + (cp >> 10), 0xdc00 + (cp & 0x3ff));
      }
    }
    return out;
  }

  var B64_CHARS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';

  function bytesToBase64(bytes) {
    var out = '';
    for (var i = 0; i < bytes.length; i += 3) {
      var b0 = bytes[i] & 0xff;
      var b1 = i + 1 < bytes.length ? bytes[i + 1] & 0xff : 0;
      var b2 = i + 2 < bytes.length ? bytes[i + 2] & 0xff : 0;
      out += B64_CHARS.charAt(b0 >> 2);
      out += B64_CHARS.charAt(((b0 & 3) << 4) | (b1 >> 4));
      out += i + 1 < bytes.length ? B64_CHARS.charAt(((b1 & 15) << 2) | (b2 >> 6)) : '=';
      out += i + 2 < bytes.length ? B64_CHARS.charAt(b2 & 63) : '=';
    }
    return out;
  }

  var B64_LOOKUP = (function () {
    var map = {};
    for (var i = 0; i < B64_CHARS.length; i++) map[B64_CHARS.charAt(i)] = i;
    return map;
  })();

  function base64ToBytes(text) {
    var clean = String(text).replace(/[^A-Za-z0-9+/]/g, '');
    var out = [];
    for (var i = 0; i < clean.length; i += 4) {
      var c0 = B64_LOOKUP[clean.charAt(i)];
      var c1 = B64_LOOKUP[clean.charAt(i + 1)];
      var c2 = clean.charAt(i + 2) ? B64_LOOKUP[clean.charAt(i + 2)] : 0;
      var c3 = clean.charAt(i + 3) ? B64_LOOKUP[clean.charAt(i + 3)] : 0;
      if (c0 === undefined || c1 === undefined) break;
      out.push((c0 << 2) | (c1 >> 4));
      if (i + 2 < clean.length) out.push(((c1 & 15) << 4) | (c2 >> 2));
      if (i + 3 < clean.length) out.push(((c2 & 3) << 6) | c3);
    }
    return out;
  }

  function hexEncode(bytes) {
    var out = '';
    for (var i = 0; i < bytes.length; i++) {
      var hex = (bytes[i] & 0xff).toString(16);
      out += hex.length === 1 ? '0' + hex : hex;
    }
    return out;
  }

  function hexDecode(text) {
    var clean = String(text).replace(/[^0-9a-fA-F]/g, '');
    if (clean.length % 2 !== 0) clean = clean.slice(0, -1);
    var out = [];
    for (var i = 0; i < clean.length; i += 2) {
      out.push(parseInt(clean.substr(i, 2), 16));
    }
    return out;
  }

  function asBytes(value) {
    if (value && value.bytes && typeof value.bytes.length === 'number') {
      return Array.prototype.slice.call(value.bytes);
    }
    if (value && typeof value.length === 'number') {
      return Array.prototype.slice.call(value);
    }
    if (typeof value === 'string') return utf8Encode(value);
    return [];
  }

  function makeBuffer(bytes) {
    return {
      bytes: bytes,
      length: bytes.length,
      toString: function (encoding) {
        var enc = String(encoding || 'utf8').toLowerCase();
        if (enc === 'base64') return bytesToBase64(bytes);
        if (enc === 'hex') return hexEncode(bytes);
        if (enc === 'latin1' || enc === 'binary') {
          return String.fromCharCode.apply(null, bytes);
        }
        return utf8Decode(bytes);
      }
    };
  }

  var bufferUtil = {
    from: function (value, encoding) {
      var enc = String(encoding || 'utf8').toLowerCase();
      if (typeof value === 'string') {
        if (enc === 'base64') return makeBuffer(base64ToBytes(value));
        if (enc === 'hex') return makeBuffer(hexDecode(value));
        return makeBuffer(utf8Encode(value));
      }
      return makeBuffer(asBytes(value));
    },
    bufToString: function (buf, encoding) {
      var bytes = asBytes(buf);
      var enc = String(encoding || 'utf8').toLowerCase();
      if (enc === 'base64') return bytesToBase64(bytes);
      if (enc === 'hex') return hexEncode(bytes);
      if (enc === 'latin1' || enc === 'binary') {
        return String.fromCharCode.apply(null, bytes);
      }
      return utf8Decode(bytes);
    }
  };

  // ---------------- HTTP 桥接 ----------------
  var httpSeq = 0;
  var httpCallbacks = new Map();

  function lxRequest(url, options, callback) {
    options = options || {};
    var id = ++httpSeq;
    httpCallbacks.set(id, callback);
    var payload = {
      url: String(url),
      method: String(options.method || 'GET').toUpperCase(),
      headers: options.headers || {},
      body: options.body === undefined ? null : options.body,
      timeoutMs: Math.max(1000, Number(options.timeout) || 10000)
    };
    try {
      __hostHttpRequest(id, JSON.stringify(payload));
    } catch (error) {
      httpCallbacks.delete(id);
      if (typeof callback === 'function') {
        callback(new Error(String((error && error.message) || error)), null);
      }
    }
    return function cancel() {
      httpCallbacks.delete(id);
    };
  }

  globalThis.__lxDeliverHttp = function (id, resultJson) {
    var callback = httpCallbacks.get(id);
    httpCallbacks.delete(id);
    if (typeof callback !== 'function') return;
    var result;
    try {
      result = JSON.parse(resultJson);
    } catch (error) {
      result = { error: '响应解析失败' };
    }
    if (result.error) {
      try {
        callback(new Error(String(result.error)), null);
      } catch (error) {
        // 忽略回调内抛错，避免打断宿主循环。
      }
      return;
    }
    var response = {
      statusCode: result.statusCode,
      headers: result.headers || {},
      body: result.body,
      url: result.url || ''
    };
    try {
      callback(null, response, result.body);
    } catch (error) {
      // 同上。
    }
  };

  // ---------------- LX 全局对象 ----------------
  var handlers = Object.create(null);

  var lx = {
    EVENT_NAMES: EVENT_NAMES,
    version: '2.6.0',
    env: 'desktop',
    currentScriptInfo: globalThis.__lxScriptMeta || {},
    request: lxRequest,
    on: function (event, handler) {
      if (typeof handler === 'function') handlers[String(event)] = handler;
    },
    send: function (event, data) {
      var json = 'null';
      try {
        json = JSON.stringify(data === undefined ? null : data);
      } catch (error) {
        json = 'null';
      }
      try {
        __hostLxSend(String(event), json);
      } catch (error) {
        // 忽略宿主上报异常。
      }
    },
    utils: {
      buffer: bufferUtil,
      crypto: {
        md5: function (value) {
          return __hostMd5(typeof value === 'string' ? value : String(value));
        },
        aesEncrypt: function () {
          throw new Error('当前兼容层暂不支持 aesEncrypt');
        }
      }
    }
  };

  globalThis.lx = lx;

  globalThis.console = {
    log: function () {},
    info: function () {},
    warn: function () {},
    error: function () {},
    debug: function () {},
    group: function () {},
    groupEnd: function () {},
    groupCollapsed: function () {},
    table: function () {}
  };

  globalThis.btoa = function (value) {
    return bytesToBase64(utf8Encode(String(value)));
  };
  globalThis.atob = function (value) {
    return utf8Decode(base64ToBytes(String(value)));
  };

  globalThis.__lxInvoke = function (id, action, source, infoJson) {
    var handler = handlers[EVENT_NAMES.request];
    var promise;
    try {
      if (typeof handler !== 'function') throw new Error('音源未注册请求处理器');
      var info = JSON.parse(infoJson);
      promise = Promise.resolve(handler({ action: action, source: source, info: info }));
    } catch (error) {
      promise = Promise.reject(error);
    }
    promise.then(
      function (value) {
        var json = 'null';
        try {
          json = JSON.stringify(value === undefined ? null : value);
        } catch (error) {
          json = 'null';
        }
        __hostResolveInvoke(id, json);
      },
      function (error) {
        var message = error && error.message ? error.message : String(error);
        __hostRejectInvoke(id, message);
      }
    );
  };
})();
