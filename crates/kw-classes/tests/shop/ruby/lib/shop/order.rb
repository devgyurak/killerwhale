require_relative 'common'

module Shop
  class Order < BaseEntity
    LARGEST = 100

    module Finders
      def last; end
    end

    extend Finders
    include Comparable

    attr_accessor :status
    attr_reader :total

    def initialize(customer, lines: [], *rest)
      @customer = customer
      @lines = lines
      @total = Money.new(0, 'EUR')
      @listener = Listener.new
    end

    def add_line(line)
      @lines << line
      self
    end

    def self.from(lines) = new(nil, lines: lines)

    private

    def check; end
  end

  class Point < Struct.new(:x, :y); end
end
