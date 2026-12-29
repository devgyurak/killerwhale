# frozen_string_literal: true

module Shop
  module Auditable
    def changed(entity); end
  end

  class BaseEntity
    include Auditable
    attr_reader :id

    class Listener
      def initialize
        @entity = BaseEntity.new
      end
    end

    def new?
      id.nil?
    end
  end

  Money = Struct.new(:cents, :currency) do
    def zero? = cents.zero?
  end
end
