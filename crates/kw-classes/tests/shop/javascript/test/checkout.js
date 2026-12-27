const { StripeGateway: Stripe } = require('../lib');

module.exports = class Checkout {
  constructor() {
    this.gateway = new Stripe('key');
  }
};
