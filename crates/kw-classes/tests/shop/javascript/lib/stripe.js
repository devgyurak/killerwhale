'use strict';
const Gateway = require('./gateway');
const { Receipt } = require('./receipts');

const StripeGateway = module.exports = function (key) {
  Gateway.call(this, 'stripe');
  this.last = new Receipt();
};

StripeGateway.prototype = Object.create(Gateway.prototype);
StripeGateway.prototype.constructor = StripeGateway;
StripeGateway.prototype.charge = function (order) {
  return this.last;
};
