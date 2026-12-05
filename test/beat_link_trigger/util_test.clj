(ns beat-link-trigger.util-test
  "Tests for the pure helper functions in `beat-link-trigger.util`.
  These avoid anything that needs a network, MIDI devices, or a GUI."
  (:require [clojure.test :refer [deftest is testing]]
            [beat-link-trigger.util :as util]))

(deftest file-type-mapping
  (testing "each file type keyword round-trips through its extension"
    (doseq [[kind ext] {:configuration    "blt"
                        :trigger-export   "bltx"
                        :metadata-archive "blm"
                        :playlist         "csv"
                        :show             "bls"}]
      (is (= ext (util/extension-for-file-type kind)))
      (is (= kind (util/file-type-for-extension ext)))))
  (testing "unknown types and extensions give nil"
    (is (nil? (util/extension-for-file-type :nope)))
    (is (nil? (util/file-type-for-extension "txt")))))

(deftest file-type-from-path
  (is (= :show (util/file-type "My Show.bls")))
  (is (= :configuration (util/file-type "/tmp/settings.blt")))
  (is (= :trigger-export (util/file-type "export.bltx")))
  (is (nil? (util/file-type "notes.txt")))
  (is (nil? (util/file-type "no-extension"))))

(deftest trim-extension
  (is (= "show" (util/trim-extension "show.bls")))
  (is (= "archive.tar" (util/trim-extension "archive.tar.gz")) "only the last extension is removed")
  (is (= "plain" (util/trim-extension "plain")))
  (is (= ".hidden" (util/trim-extension ".hidden")) "a leading dot is not treated as an extension"))

(deftest remove-blanks
  (is (nil? (util/remove-blanks "")))
  (is (nil? (util/remove-blanks "   ")))
  (is (nil? (util/remove-blanks nil)))
  (is (= "x" (util/remove-blanks "x")))
  (is (= "fallback" (or (util/remove-blanks "  ") "fallback"))))

(deftest assign-unique-name
  (testing "untitled names"
    (is (= "Untitled" (util/assign-unique-name [])))
    (is (= "Untitled 2" (util/assign-unique-name ["Untitled"])))
    (is (= "Untitled 4" (util/assign-unique-name ["untitled" "Untitled 3"])) "matching ignores case")
    (is (= "Untitled" (util/assign-unique-name ["Drop"] "   ")) "a blank base name means Untitled"))
  (testing "copies of a named element"
    (is (= "Drop Copy" (util/assign-unique-name ["Drop"] "Drop")))
    (is (= "Drop Copy 2" (util/assign-unique-name ["Drop" "Drop Copy"] "Drop")))
    (is (= "Drop Copy 3" (util/assign-unique-name ["Drop" "Drop Copy" "Drop Copy 2"] "Drop Copy 2"))
        "a trailing number is stripped, and Copy is not added twice")
    (is (= "Drop copy 2" (util/assign-unique-name ["drop copy"] "Drop copy"))
        "an existing copy suffix keeps its own case")))

(deftest interval-lt-ordering
  (testing "intervals are [from to), points are [n n]"
    (is (true? (util/interval-lt [0 4] [4 8])) "touching intervals do not overlap")
    (is (false? (util/interval-lt [0 5] [4 8])) "overlapping intervals are not ordered")
    (is (true? (util/interval-lt [3 3] [4 4])))
    (is (false? (util/interval-lt [4 4] [4 4])))
    (is (false? (util/interval-lt [0 nil] [5 9])) "nil upper bound is positive infinity")
    (is (false? (util/interval-lt [0 4] [nil 9])) "nil lower bound is negative infinity")))

(deftest interval-map
  (let [m (-> util/empty-interval-map
              (util/iassoc 1 5 :intro)
              (util/iassoc 3 9 :build)
              (util/iassoc 9 nil :drop))]
    (testing "point lookups"
      (is (= #{} (util/iget m 0)))
      (is (= #{:intro} (util/iget m 1)))
      (is (= #{:intro :build} (util/iget m 4)))
      (is (= #{:build} (util/iget m 5)) "upper bound is exclusive")
      (is (= #{:drop} (util/iget m 1000)) "nil upper bound runs forever"))
    (testing "range lookups return anything overlapping"
      (is (= #{:intro :build} (util/iget m 0 4)))
      (is (= #{:build :drop} (util/iget m 6 12)))
      (is (= #{:build :drop} (util/iget m [6 12])) "an interval vector works too"))
    (testing "removing a value from part of its range"
      (let [m2 (util/idissoc m 3 5 :intro)]
        (is (= #{:intro} (util/iget m2 2)))
        (is (= #{:build} (util/iget m2 4)))))))
