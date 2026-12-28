// Run by the official launcher's own program in its Node mode, see official.rs.
// Arguments: the official launcher's version folder, and a request as JSON.
// Answers with one line of JSON. Nothing secret leaves this process: the
// answer holds signatures, never what they were made with.
const fs = require('fs'), path = require('path'), crypto = require('crypto');
const [root, request] = process.argv.slice(1);
const answer = (value) => { fs.writeSync(1, '\n@@' + JSON.stringify(value) + '\n'); process.exit(0); };
try {
  const req = JSON.parse(request);
  if (req.op === 'sign') {
    const { cutils } = require(path.join(root, 'resources/app.asar.unpacked/node_modules/napi-cutils/dist/index.js'));
    const cfg = JSON.parse(cutils.extApi1(path.join(root, 'res/app_config.dat')));
    cutils.extApi2(cfg.secretKey, cfg.appId, cfg.channelCode);
    const { launcherId, gameId, appId, channelCode } = cfg;
    const signs = req.items.map((text) => cutils.extApi3(text.replaceAll('{launcherId}', launcherId)));
    answer({ launcherId, gameId: String(gameId), appId: String(appId), channelCode, signs });
  } else if (req.op === 'index') {
    const main = fs.readFileSync(path.join(root, 'resources/app.asar/main.js'), 'latin1');
    const constant = (name) => {
      const found = main.match(new RegExp(`"${name}":"([^"]+)"`));
      if (!found) throw new Error(`the official launcher has changed: no constant ${name}`);
      return Buffer.from(found[1], 'utf8');
    };
    const key = constant('HM');
    const cipher = crypto.createDecipheriv(`aes-${key.length * 8}-cbc`, key, constant('rs'));
    const data = Buffer.from(fs.readFileSync(req.from, 'utf8'), 'base64');
    fs.writeFileSync(req.to, Buffer.concat([cipher.update(data), cipher.final()]));
    answer({ ok: true });
  } else {
    throw new Error('unknown request');
  }
} catch (e) {
  answer({ error: String((e && e.message) || e) });
}
