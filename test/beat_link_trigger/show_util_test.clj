(ns beat-link-trigger.show-util-test
  "Tests for the pure helper functions in `beat-link-trigger.show-util`."
  (:require [clojure.test :refer [deftest is testing]]
            [beat-link-trigger.show-util :as su])
  (:import [java.awt Color]
           [java.util UUID]))

(deftest context-kinds
  (is (su/track? {:signature "abc"}))
  (is (not (su/track? {:uuid (UUID/randomUUID)})))
  (is (su/phrase? {:uuid (UUID/randomUUID)}))
  (is (not (su/phrase? {:signature "abc"}))))

(deftest phrase-registry
  (let [uuid (UUID/randomUUID)
        show {:file "/tmp/example.bls"}]
    (try
      (su/phrase-added show uuid)
      (is (= "/tmp/example.bls" (su/show-file-from-phrase uuid)))
      (is (= "/tmp/example.bls" (su/show-file-from-phrase {:uuid uuid})) "a phrase map works as well as a UUID")
      (su/phrase-removed {:uuid uuid})
      (is (nil? (su/show-file-from-phrase uuid)))
      (finally (su/phrase-removed uuid)))))

(deftest hue-conversions
  (testing "pure hues"
    (is (= (Color. 255 0 0) (su/hue-to-color 0.0)))
    (is (= (Color. 0 255 0) (su/hue-to-color 120.0)))
    (is (= (Color. 0 0 255) (su/hue-to-color 240.0))))
  (testing "a hue survives a round trip through Color, within rounding"
    (doseq [hue [0.0 30.0 120.0 200.0 300.0]]
      (is (< (Math/abs (- hue (su/color-to-hue (su/hue-to-color hue)))) 1.5)
          (str "hue " hue)))))

(deftest loop-phrase-trigger-beat
  ;; A loop section of two bars (8 beats) starting at bar 1.
  (let [runtime-info {:sections {:loop [1 3]}}]
    (is (= [1 false] (su/loop-phrase-trigger-beat runtime-info 1 :loop)))
    (is (= [7 false] (su/loop-phrase-trigger-beat runtime-info 7 :loop)))
    (is (= [8 true] (su/loop-phrase-trigger-beat runtime-info 8 :loop)) "the last beat flags that a loop comes next")
    (is (= [1 false] (su/loop-phrase-trigger-beat runtime-info 9 :loop)) "beat 9 wraps back to 1")
    (is (= [8 true] (su/loop-phrase-trigger-beat runtime-info 16 :loop)))
    (is (= [3 false] (su/loop-phrase-trigger-beat runtime-info 19 :loop)))))

(deftest cue-canvas-geometry
  (testing "bar spacing leaves the margin on both sides"
    (is (= 4 su/cue-canvas-margin))
    (is (= 25 (su/cue-canvas-preview-bar-spacing 4 108)))
    (is (= 33 (su/cue-canvas-preview-bar-spacing 3 108)) "spacing is rounded down"))
  (testing "bar x positions start after the margin"
    (is (= 4 (su/cue-canvas-preview-bar-x 0 25)))
    (is (= 54 (su/cue-canvas-preview-bar-x 2 25)))))

(deftest symbol-naming
  (testing "show prefixes come from the file name"
    (is (= "show-my-big-show-" (su/symbol-prefix-for-show {:file (java.io.File. "/tmp/My Big_Show.bls")})))
    (is (= "show-a-b-" (su/symbol-prefix-for-show {:file "a!!b.bls"}))))
  (testing "titles are slugged"
    (is (= "untitled-" (su/symbol-section-for-title nil)))
    (is (= "untitled-" (su/symbol-section-for-title "  ")))
    (is (= "drop-the-bass" (su/symbol-section-for-title "  Drop the BASS!! ")))
    (is (= "intro-v2" (su/symbol-section-for-title "__Intro (v2)__")))))
