'use strict';
var util = require('util');
var EventEmitter = require('events').EventEmitter;

function Gateway(name) {
  this.name = name;
}
util.inherits(Gateway, EventEmitter);

Gateway.prototype.charge = function (order) {
  throw new Error('not written');
};
Gateway.known = [];

module.exports = Gateway;
