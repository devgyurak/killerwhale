import { Amount, BaseEntity } from '../common';
import { Coupon } from '@shop/promotions';

export const Status = Object.freeze({ New: 'new', Paid: 'paid' });

export class Order extends BaseEntity {
  total = new Amount(0);
  coupon = new Coupon();
  #lines = [];

  static from(lines) {
    return new Order();
  }

  get isEmpty() {
    return this.#lines.length === 0;
  }

  addLine(line) {
    const add = (it) => this.#lines.push(it);
    add(line);
  }
}

export default class OrderLine {
  constructor(product, count = 1) {
    this.product = product;
    this.price = new Amount(product.price * count);
  }
}
