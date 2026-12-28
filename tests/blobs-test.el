;;; blobs-test.el --- everyone at once, in Emacs  -*- lexical-binding: t -*-
;; emacs -Q --batch -L . -l tests/ui-test.el -l tests/blobs-test.el -f ert-run-tests-batch-and-exit
;; First how blobs move, as in `gossipd/tui/src/blobs.rs'; then their page.

(require 'gossip-blobs)

;;; How they move

(defun bl-who (n &optional groups)
  "N of them, half of them here, some in two groups across both sides if GROUPS."
  (cl-loop for i below n
           for group = (and groups (> i 0) (nth (mod i 3) '(nil "api" "books")))
           collect (list (format "p%02d" i) (/= 0 (mod i 3)) (< i (/ (1+ n) 2)) group)))

(defun bl-tank (who w h &optional still)
  (let ((tank (gossip-tank--make :still still)))
    (gossip-tank--set tank who (float w) (float h) 0.0)
    tank))

(defun bl-points (b)
  "The outline of the blob B."
  (cl-loop for k below gossip-blob--points
           for r = (/ (aref (gossip-blob--ring b) k) (expt (float gossip-blob--one) 2))
           collect (cons (+ (gossip-blob--x b) (* r (aref gossip-blob--cos k)))
                         (+ (gossip-blob--y b) (* r (aref gossip-blob--sin k))))))

(defun bl-gap (a b)
  "The smallest distance between the edges of A and B."
  (cl-flet ((one (a b)
              (cl-loop for (x . y) in (bl-points a)
                       for dx = (- x (gossip-blob--x b)) for dy = (- y (gossip-blob--y b))
                       minimize (- (sqrt (+ (* dx dx) (* dy dy))) (gossip-blob--edge b (atan dy dx))))))
    (min (one a b) (one b a))))

(defun bl-check (tank now what)
  "Everything that has to hold at any moment."
  (let* ((n (length (gossip-tank--blobs tank)))
         (talk (gossip-tank--talking tank)))
    (cl-loop
     for (a . rest) on (append (gossip-tank--blobs tank) nil) for i from 0 do
     (cl-loop for (x . y) in (bl-points a) do
              (unless (and (<= 0 x (gossip-tank--w tank)) (<= 0 y (gossip-tank--h tank)))
                (ert-fail (format "%s at %.2f: %s is out at %.1f,%.1f" what now (gossip-blob--id a) x y))))
     (cl-loop for b in rest for j from (1+ i)
              for gap = (bl-gap a b) for talks = (aref talk (+ (* i n) j)) do
              (unless (> gap (if talks 0.3 1.4))
                (ert-fail (format "%s at %.2f: %s and %s are %.2f apart, talk: %s"
                                  what now (gossip-blob--id a) (gossip-blob--id b) gap talks)))))))

(defun bl-away (b)
  "How far the blob B is from its place."
  (let ((dx (- (gossip-blob--x b) (gossip-blob--home-x b))) (dy (- (gossip-blob--y b) (gossip-blob--home-y b))))
    (sqrt (+ (* dx dx) (* dy dy)))))

(defun bl-run (tank from to &optional every what)
  "Move TANK on from FROM to TO, and check it at every EVERYth picture."
  (let ((now from) (i 0))
    (while (< now to)
      (setq now (+ now 0.05) i (1+ i))
      (gossip-tank--advance tank now)
      (when (and every (zerop (mod i every))) (bl-check tank now what)))
    now))

;; As it is when installed: these run many thousand times.
(mapatoms (lambda (s)
            (when (and (string-match-p "\\`\\(?:gossip-\\(?:tank\\|blob\\|area\\)-\\|bl-\\(?:gap\\|check\\|points\\|away\\|run\\)\\'\\)" (symbol-name s)) (fboundp s))
              (let ((f (symbol-function s)))
                (unless (or (byte-code-function-p f) (subrp f) (macrop f))
                  (byte-compile s))))))

(defun bl-long-talk (n w h &optional groups)
  "Let N of them talk at random in W by H, some of them in GROUPS, and then rest."
  (let ((what (format "%d in %dx%d%s" n w h (if groups ", grouped" "")))
        (tank (bl-tank (bl-who n groups) w h)) (now 0.0) (last 0.0))
    (random (format "%d" n))
    (dotimes (_ 12)
      (gossip-tank--said tank (format "p%02d" (random n)) (format "p%02d" (random n)) now)
      (setq last now
            now (bl-run tank now (+ now 0.2 (/ (random 20) 10.0)) 5 what)))
    (while (gossip-tank--moving-p tank)
      (setq now (bl-run tank now (+ now 0.5) 10 what))
      (should (< now (+ last gossip-tank--talk gossip-tank--calm 0.7))))
    (let ((at (mapcar #'gossip-blob--x (gossip-tank--blobs tank))))
      (gossip-tank--advance tank (+ now 100))
      (should (equal at (mapcar #'gossip-blob--x (gossip-tank--blobs tank)))))
    (when (<= n 10)
      (seq-doseq (b (gossip-tank--blobs tank))
        (unless (< (bl-away b) 1.5)
          (ert-fail (format "%s: %s is not home" what (gossip-blob--id b))))))))

;; Only those who talk touch, nothing leaves the picture, and all come to rest.
(ert-deftest bl-few-talk () (bl-long-talk 2 118 46) (bl-long-talk 7 118 46) (bl-long-talk 7 118 46 t) (bl-long-talk 7 78 26))
(ert-deftest bl-many-talk () (bl-long-talk 12 200 90) (bl-long-talk 12 78 26 t))
(ert-deftest bl-as-many-as-can-be-talk () (bl-long-talk 20 118 46))

(ert-deftest bl-who-talks-meets-and-parts-again ()
  (dolist (still '(nil t))
    (let ((tank (bl-tank (bl-who 7) 118 46 still)) (met 0) (now 1.1))
      (gossip-tank--said tank "p01" "p05" 1.0)
      (gossip-tank--said tank "p05" "p02" 1.1)
      (cl-flet ((near (a b) (< (bl-gap (gossip-tank--find tank a) (gossip-tank--find tank b)) 2.0)))
        (while (< now 7)
          (setq now (bl-run tank now (+ now 0.1) 2 "three talk"))
          ;; The third two only have a friend in common.
          (when (and (> now 3.5) (near "p01" "p05") (near "p05" "p02") (not (near "p01" "p02")))
            (setq met (1+ met)))))
      (should (> met 20))
      (should (equal (gossip-tank--with tank "p05" now) '("p02" "p01")))
      (should (eq (and (gossip-tank--changes tank now) t) still))
      (setq now (bl-run tank now 20.0))
      (should-not (gossip-tank--with tank "p05" now))
      (bl-check tank now "apart")
      (seq-doseq (b (gossip-tank--blobs tank)) (should (< (bl-away b) 1.0)))
      (should-not (or (gossip-tank--moving-p tank) (gossip-tank--changes tank now))))))

(ert-deftest bl-choosing-gathers-but-does-not-touch ()
  (dolist (still '(nil t))
    (let ((tank (bl-tank (bl-who 7) 118 46 still)) (now 0.0))
      (should (= 7 (length (gossip-tank--within tank '((0 . 0) (118 . 0) (118 . 46) (0 . 46))))))
      (should-not (gossip-tank--within tank '((0 . 0) (1 . 0) (1 . 1))))
      (should-not (gossip-tank--within tank nil))
      (dolist (id '("p01" "p05" "p06" "p06" "nobody")) (gossip-tank--toggle tank id now))
      (should (equal (gossip-tank--chosen tank) '("p01" "p05")))
      (gossip-tank--pull tank 40.0 20.0 now)
      (setq now (bl-run tank now 5.0 4 "gathering"))
      (dolist (id '("p01" "p05"))
        (let ((b (gossip-tank--find tank id)))
          (should (< (sqrt (+ (expt (- (gossip-blob--x b) 40) 2) (expt (- (gossip-blob--y b) 20) 2))) 16))
          (should (eq b (gossip-tank--under tank (gossip-blob--x b) (gossip-blob--y b))))))
      ;; Told: now they do touch, where they were pulled.
      (let ((place (gossip-tank--hold tank)))
        (gossip-tank--choose tank nil now)
        (gossip-tank--said tank "p00" "p01" now place)
        (gossip-tank--said tank "p00" "p05" now place))
      (setq now (bl-run tank now (+ now 4) 4 "told"))
      (let ((me (gossip-tank--find tank "p00")))
        (should (< (sqrt (+ (expt (- (gossip-blob--x me) 40) 2) (expt (- (gossip-blob--y me) 20) 2))) 16))))))

(ert-deftest bl-people-come-and-go ()
  (let ((tank (bl-tank (bl-who 5) 100 40)))
    (gossip-tank--toggle tank "p04" 0.0)
    (gossip-tank--hang tank '("p03" 5.0 5.0) 0.0)
    (gossip-tank--said tank "p03" "p04" 0.0)
    (gossip-tank--advance tank 0.1)
    (gossip-tank--set tank (bl-who 3) 100.0 40.0 0.1)
    (should-not (or (gossip-tank--chosen tank) (gossip-tank--grab tank)))
    ;; In a window of another size they are where they were.
    (let ((x (gossip-blob--x (gossip-tank--find tank "p01"))))
      (gossip-tank--set tank (bl-who 3) 200.0 60.0 0.1)
      (should (< (abs (- (gossip-blob--x (gossip-tank--find tank "p01")) (* 2 x))) 0.01)))
    ;; An hour later, as after closing the lid.
    (gossip-tank--set tank (bl-who 20) 60.0 20.0 1.0)
    (gossip-tank--advance tank 3600.0)
    (seq-doseq (b (gossip-tank--blobs tank)) (should (< -1 (gossip-blob--x b) 61)))
    (gossip-tank--set tank nil 0.0 0.0 3600.0)
    (gossip-tank--advance tank 3601.0)
    (gossip-tank--pull tank 3.0 3.0 3601.0)
    (should-not (or (gossip-tank--moving-p tank) (gossip-tank--under tank 0.0 0.0)))))

(ert-deftest bl-two-on-their-way-home-need-not-pass ()
  (let* ((tank (bl-tank (bl-who 7) 118 46)) (a (gossip-tank--find tank "p01")) (b (gossip-tank--find tank "p02"))
         (home (gossip-blob--home-x a)))
    (cl-rotatef (gossip-blob--x a) (gossip-blob--x b))
    (cl-rotatef (gossip-blob--y a) (gossip-blob--y b))
    (gossip-tank--advance tank 0.1)
    (should (= home (gossip-blob--home-x b)))
    (should (< (bl-away a) 1.5))))

;;; The page

(defvar bl-now ut-now)
(defvar bl-flushed 0)

(defmacro bl-with (picture &rest body)
  "Run BODY on the page with agents and people, as blobs if PICTURE, else as rows."
  (declare (indent 1))
  `(let ((bl-now ut-now) (bl-flushed 0))
     (ut-with
       (setq gossip-animate t)
       (cl-letf (((symbol-function 'float-time)
                  (lambda (&optional time) (if time (time-convert time 'integer) bl-now)))
                 ((symbol-function 'gossip-blobs--space) (lambda () (and ,picture '(118.0 46.0 10))))
                 ((symbol-function 'image-flush) (lambda (&rest _) (setq bl-flushed (1+ bl-flushed))))
                 ((symbol-function 'create-image) (lambda (data &rest _) (list 'image :data data))))
         (gossip-everyone)
         (ut-agents)
         (ut-answer 'msg/recent [])
         (ut-answer 'group/list [])
         (gossip-blobs--draw)
         ,@body))))

(defun bl-go (seconds)
  "Let SECONDS pass, drawing as the timer would."
  (let ((end (+ bl-now seconds)))
    (while (< bl-now end)
      (setq bl-now (+ bl-now 0.05))
      (gossip-blobs--draw))))

(defun bl-svg ()
  "What the picture says."
  (decode-coding-string
   (plist-get (cdr (get-text-property (text-property-any (point-min) (point-max) 'gossip-picture t) 'display)) :data)
   'utf-8))

(defun bl-shows (what) (or (string-search what (bl-svg)) (ert-fail (format "no %S in %s" what (bl-svg)))))

(defun bl-at (id)
  "Where the blob with ID is."
  (let ((b (gossip-tank--find gossip-blobs--tank id))) (cons (gossip-blob--x b) (gossip-blob--y b))))

(defun bl-drag (&rest points)
  "Press at the first of POINTS, move over the others, and let go."
  (gossip-blobs--press (caar points) (cdar points))
  (pcase-dolist (`(,x . ,y) (cdr points)) (gossip-blobs--drag x y))
  (gossip-blobs--release nil))

(defmacro bl-answering (answer &rest body)
  "Run BODY with ANSWER to whatever it asks the user; the prompts are in `asked'."
  (declare (indent 1))
  `(let (asked)
     (cl-letf (((symbol-function 'read-string) (lambda (p &rest _) (push p asked) ,answer))
               ((symbol-function 'completing-read) (lambda (p &rest _) (push p asked) ,answer)))
       ,@body
       asked)))

(ert-deftest bl-without-pictures-everyone-has-a-row ()
  (bl-with nil
    (dolist (s '("mira" "sam/rev" "claude" "bot" "1 agent running, 2 of 2 people online")) (ut-sees s))
    (ut-misses "talking to")
    (ut-note 'msg/sent :id "1" :key "k1" :from "me/claude" :from-name "claude" :to "sam/rev" :to-name "sam/rev"
             :kind "chat" :body "ready?" :ts bl-now)
    (gossip-blobs--draw)
    ;; On its way: nobody has heard it yet.
    (ut-misses "talking to")
    (ut-sees "waiting for sam/rev")
    (ut-note 'msg/delivered :key "k1" :msg-id "1" :from "me/claude" :to "sam/rev")
    (gossip-blobs--draw)
    (ut-sees "talking to sam/rev")
    (ut-sees "talking to claude")
    (setq bl-now (+ bl-now 9))
    (gossip-blobs--draw)
    (ut-misses "talking to")
    (ut-sees "ready?")))

(ert-deftest bl-exactly-those-who-are-chosen-get-it ()
  (dolist (picture '(nil t))
    (bl-with picture
      (gossip-blobs--choose '("me/claude" "sam" "mira"))
      (gossip-blobs--draw)
      (ut-sees "To claude, sam and mira")
      (should (equal (bl-answering "Stop at six" (ut-type "RET")) '("To claude, sam and mira: ")))
      (let ((sent (cl-loop for r = (ut-take 'msg/send) while r collect r)))
        (should (equal (mapcar (lambda (r) (plist-get (nth 1 r) :to)) sent) '("me/claude" "sam" "mira")))
        (should (cl-every (lambda (r) (equal (plist-get (nth 1 r) :body) "Stop at six")) sent))
        (should-not (gossip-tank--chosen gossip-blobs--tank))
        ;; Two were not told: they are chosen again, with the words, and nobody else.
        (funcall (nth 3 (nth 1 sent)) '(:message "too long"))
        (funcall (nth 3 (nth 2 sent)) '(:message "too long"))
        (should (equal (gossip-tank--chosen gossip-blobs--tank) '("sam" "mira")))
        (should (equal gossip-blobs--draft "Stop at six"))
        (bl-answering "Stop at six" (ut-type "RET"))
        (should (equal (plist-get (nth 1 (ut-take 'msg/send)) :to) "sam"))
        (should (equal (plist-get (nth 1 (ut-take 'msg/send)) :to) "mira"))
        (should-not (ut-take 'msg/send))))))

(ert-deftest bl-what-cannot-be-sent-is-not-lost ()
  (bl-with t
    (gossip-blobs--choose '("sam"))
    (bl-answering "important" (setq ut-live nil) (should-error (gossip-blobs-enter) :type 'user-error))
    (should (equal gossip-blobs--draft "important"))
    (should (equal (gossip-tank--chosen gossip-blobs--tank) '("sam")))
    (setq ut-live t)
    (bl-answering "important" (gossip-blobs-enter))
    ;; By now somebody else is being written to: it waits on their page.
    (gossip-blobs--choose '("mira"))
    (funcall (nth 3 (ut-take 'msg/send)) '(:message "no"))
    (should (equal (gossip-tank--chosen gossip-blobs--tank) '("mira")))
    (with-current-buffer (gethash "sam" gossip--chat-buffers)
      (should (equal (gossip-ui--draft) "important")))
    ;; Nothing written, nothing sent.
    (bl-answering "  " (gossip-blobs-enter))
    (should-not (ut-take 'msg/send))))

(ert-deftest bl-whoever-is-gone-is-not-chosen-any-more ()
  (bl-with t
    (gossip-blobs--choose '("sam" "mira"))
    (ut-people (ut-person "mira"))
    (gossip-blobs--draw)
    (should (equal (gossip-tank--chosen gossip-blobs--tank) '("mira")))
    (ut-sees "To mira")
    (ut-people)
    (gossip-blobs--draw)
    (should-error (gossip-blobs-enter) :type 'user-error)))

(ert-deftest bl-the-keys-go-round-and-choose ()
  (dolist (picture '(nil t))
    (bl-with picture
      (should-error (gossip-blobs-enter) :type 'user-error)
      (ut-type "n")
      (let ((first gossip-blobs--at))
        (should first)
        (ut-type "n SPC")
        (should-not (equal gossip-blobs--at first))
        (should (equal (gossip-tank--chosen gossip-blobs--tank) (list gossip-blobs--at)))
        (ut-type "SPC p")
        (should-not (gossip-tank--chosen gossip-blobs--tank))
        (should (equal gossip-blobs--at first))
        (ut-type "a")
        ;; All but you.
        (should (= 5 (length (gossip-tank--chosen gossip-blobs--tank))))
        (should-not (member "me" (gossip-tank--chosen gossip-blobs--tank)))
        ;; First let go of them, then leave.
        (ut-type "q")
        (should-not (gossip-tank--chosen gossip-blobs--tank))
        (should (derived-mode-p 'gossip-everyone-mode))
        (ut-type "RET")
        (should (equal gossip--chat-peer-id first))
        (gossip-everyone)
        (ut-type "q")
        (should-not (derived-mode-p 'gossip-everyone-mode))))))

(ert-deftest bl-home-leads-to-the-page ()
  (ut-with
    (ut-type "e")
    (should (derived-mode-p 'gossip-everyone-mode))))

(ert-deftest bl-the-mouse-chooses-pulls-and-opens ()
  (bl-with t
    (bl-go 3)
    ;; A loop round everyone, which never chooses you.
    (bl-drag '(0 . 0) '(118 . 0) '(118 . 46) '(0 . 46))
    (should (= 5 (length (gossip-tank--chosen gossip-blobs--tank))))
    ;; A click on nothing lets go.
    (bl-drag '(0.2 . 0.2))
    (should-not (gossip-tank--chosen gossip-blobs--tank))
    (bl-drag (bl-at "sam"))
    (bl-drag (bl-at "me/claude"))
    (should (equal (gossip-tank--chosen gossip-blobs--tank) '("sam" "me/claude")))
    (bl-drag (bl-at "me"))
    (should (equal (gossip-tank--chosen gossip-blobs--tank) '("sam" "me/claude")))
    ;; Dragging one brings the others.
    (bl-drag (bl-at "sam") '(40 . 30) '(50 . 24))
    (should (equal (gossip-tank--hold gossip-blobs--tank) '(50 . 24)))
    (bl-go 4)
    (dolist (id '("sam" "me/claude")) (should (< (abs (- (car (bl-at id)) 50)) 16)))
    ;; Told: they come together there, with you.
    (bl-answering "hello" (gossip-blobs-enter))
    (ut-note 'msg/sent :id "1" :key "1" :from "me" :to "me/claude" :to-name "claude" :kind "chat" :body "hello" :ts bl-now)
    (bl-go 2)
    (should (< (abs (- (car (bl-at "me")) 50)) 16))
    ;; Twice opens; what was chosen stays so.
    (gossip-blobs--press (car (bl-at "mira")) (cdr (bl-at "mira")))
    (gossip-blobs--release nil)
    (gossip-blobs--press (car (bl-at "mira")) (cdr (bl-at "mira")))
    (gossip-blobs--release t)
    (should (equal gossip--chat-peer-id "mira"))
    (gossip-everyone)
    (should-not (gossip-tank--chosen gossip-blobs--tank))))

(ert-deftest bl-the-picture-shows-what-is-said-and-then-rests ()
  (bl-with t
    (bl-go 14)
    (should-not (gossip-tank--moving-p gossip-blobs--tank))
    (should-not (gossip-blobs--next))
    (let ((flushed bl-flushed) (picture (bl-svg)))
      (dotimes (_ 5) (gossip-blobs--draw))
      ;; The same picture isn't made again.
      (should (= flushed bl-flushed))
      (dolist (s '(">claude<" ">sam/rev<" ">You<" "This computer" "Elsewhere")) (bl-shows s))
      (ut-note 'msg/received :id "9" :key "9" :from "sam/rev" :from-name "sam/rev" :to "me/claude" :to-name "claude"
               :kind "chat" :body "a <b> & \"c\"" :ts bl-now)
      (should gossip-blobs--timer)
      (bl-go 1)
      (should (gossip-blobs--next))
      (should-not (equal picture (bl-svg)))
      (bl-shows "a &lt;b&gt; &amp; ")
      ;; Every picture but the one on screen is given back.
      (should (> bl-flushed (+ flushed 15)))
      (bl-go 2)
      (should-not (string-search "&lt;b&gt;" (bl-svg)))
      (ut-sees "a <b> & \"c\"")
      (bl-go 24)
      (should-not (gossip-blobs--next)))))

;; Among many there is hardly ever room for a long line right above them.
(ert-deftest bl-words-go-aside-or-get-shorter-before-they-go-missing ()
  (bl-with t
    (pcase-dolist (`(,from ,to) '(("sam/rev" "me/claude") ("mira" "me/claude") ("sam" "me/bot") ("sam/rev" "me/bot")))
      (ut-note 'msg/received :id "1" :key (concat from to) :from from :from-name from :to to :to-name to
               :kind "chat" :body "Two things: rounding is done twice, and the total has no test." :ts bl-now)
      (let ((seen 0))
        (dotimes (_ 12)
          (bl-go 0.2)
          (when (string-search ">Two things" (bl-svg)) (setq seen (1+ seen))))
        (unless (>= seen 6) (ert-fail (format "%s to %s: seen %d of 12 times" from to seen)))))))

(ert-deftest bl-without-animation-nothing-moves ()
  (bl-with t
    (setq gossip-animate nil)
    (ut-note 'msg/received :id "9" :key "9" :from "sam/rev" :to "me/claude" :kind "chat" :body "now" :ts bl-now)
    (gossip-blobs--draw)
    (let ((picture (bl-svg)))
      (should-not (gossip-tank--moving-p gossip-blobs--tank))
      (bl-shows ">now<")
      (bl-go 1)
      (should (equal picture (bl-svg)))
      ;; The words go, later those who talked: it says when to look again.
      (should (< 1 (gossip-blobs--next) 2.6))
      (bl-go 2)
      (should (< 4 (gossip-blobs--next) 8)))))

(ert-deftest bl-names-cannot-break-the-picture ()
  (bl-with t
    (ut-people (ut-person "x" :name "<script>&\uffff\ue000 'a' \"b\"\x3fffff\nand a very long name indeed")
               (ut-person "y" :name "日本語の名前です" :unread 120))
    (gossip-blobs--draw)
    (bl-shows ">99<")
    (when (fboundp 'libxml-parse-xml-region)
      (with-temp-buffer
        (insert (with-current-buffer "*gossip everyone*" (bl-svg)))
        (let ((tree (libxml-parse-xml-region (point-min) (point-max))))
          (should (eq (car tree) 'svg))
          (should (> (length (assq 'g (cddr tree))) 5)))))
    (should-not (string-search "\uffff" (bl-svg)))))

(ert-deftest bl-what-is-held-back-touches-nobody ()
  (bl-with t
    (ut-note 'msg/received :id "9" :key "9" :from "sam" :from-name "sam" :to "me/claude" :to-name "claude"
             :kind "chat" :body "psst" :held t :ts bl-now)
    (gossip-blobs--draw)
    (should-not (gossip-tank--talks gossip-blobs--tank))
    (ut-sees "held back from claude")))

(ert-deftest bl-several-at-once-is-one-line ()
  (bl-with nil
    (dolist (to '("sam" "mira" "me/claude"))
      (dotimes (_ 2)                    ; Between those here it is told twice.
        (ut-note 'msg/sent :id to :key to :from "me" :to to :to-name (string-remove-prefix "me/" to)
                 :kind "chat" :body "Stop at six" :ts bl-now)))
    (gossip-blobs--draw)
    (should (= 1 (ut-times "Stop at six")))
    (ut-sees "You → sam, mira and claude")
    (ut-sees "waiting for sam and mira")))

(ert-deftest bl-what-was-said-before-is-there ()
  (bl-with nil
    (gossip-everyone)
    ;; Something new comes before the answer does.
    (ut-note 'msg/received :id "3" :key "3" :from "sam" :from-name "sam" :to "me" :kind "chat" :body "third" :ts bl-now)
    (ut-answer 'msg/recent
               (vector (ut-said "1" "sam" "me/claude" "first" :delivered t) (ut-said "2" "me/claude" "sam" "second" :delivered t)
                       (ut-said "3" "sam" "me" "third" :delivered t)))
    (gossip-blobs--draw)
    (should (string-match-p "first\\(.\\|\n\\)*second\\(.\\|\n\\)*third" (ut-text)))
    (should (= 1 (ut-times "third")))))

(ert-deftest bl-an-older-gossipd-will-do ()
  (bl-with t
    (gossip-everyone)
    (cl-letf (((symbol-function 'message) (lambda (&rest args) (ert-fail (apply #'format args)))))
      (funcall (nth 3 (ut-take 'msg/recent)) '(:message "unknown method"))
      (funcall (nth 3 (ut-take 'group/list)) '(:message "unknown method")))
    (gossip-blobs--draw)
    (bl-shows ">claude<")))

(ert-deftest bl-a-flood-is-one-picture ()
  (bl-with t
    (let ((flushed bl-flushed) (start (current-time)))
      (dotimes (i 500)
        (ut-note 'msg/received :id "x" :key (format "%d" i) :from "sam" :from-name "sam" :to "me/claude" :to-name "claude"
                 :kind "chat" :body (format "line %d" i) :ts bl-now))
      (should (= flushed bl-flushed))
      (should (<= (length gossip-blobs--recent) 200))
      (should (< (time-to-seconds (time-subtract nil start)) 3))
      (gossip-blobs--draw)
      (ut-sees "line 499"))))

;;; Groups

(defun bl-groups (&rest groups)
  (ut-note 'group/changed)
  (ut-answer 'group/list (vconcat groups))
  (gossip-blobs--draw))

(ert-deftest bl-a-group-is-made-changed-and-broken-up ()
  (bl-with t
    (gossip-blobs--choose '("me/claude" "sam/rev"))
    (bl-answering " api " (ut-type "g"))
    (should (equal (nth 1 (ut-take 'group/set)) '(:name "api" :members ["me/claude" "sam/rev"])))
    (should-not (gossip-tank--chosen gossip-blobs--tank))
    (bl-groups '(:name "api" :only :json-false :members ["me/claude" "sam/rev"]))
    (bl-shows ">api<")
    (bl-shows "stroke-dasharray")
    ;; One more, whatever the capitals.
    (gossip-blobs--choose '("mira"))
    (bl-answering "API" (ut-type "g"))
    (should (equal (nth 1 (ut-take 'group/set)) '(:name "api" :members ["me/claude" "sam/rev" "mira"])))
    (gossip-blobs--choose '("me/claude"))
    (cl-flet ((change (answer) (bl-answering answer (ut-type "g")) (nth 1 (ut-take 'group/set))))
      (should (equal (change "Only among themselves (off)") '(:name "api" :only t)))
      (should (equal (change "Take claude out") '(:name "api" :members ["sam/rev"])))
      (should (equal (change "Break up") '(:name "api" :members [])))
      (should (equal (change "Another name") '(:name "api" :rename "Another name"))))
    (bl-answering "Write to all of them" (ut-type "g"))
    (should (equal (gossip-tank--chosen gossip-blobs--tank) '("me/claude" "sam/rev")))
    (bl-groups '(:name "api" :only t :members ["me/claude" "sam/rev"]))
    (bl-shows "api, only among themselves")
    ;; Its name chooses all of it.
    (gossip-blobs--choose nil)
    (let ((a (seq-find #'gossip-area--group (gossip-tank--areas gossip-blobs--tank))))
      (bl-drag (cons (+ 5 (gossip-area--x a)) (+ 0.5 (gossip-area--y a)))))
    (should (equal (gossip-tank--chosen gossip-blobs--tank) '("me/claude" "sam/rev")))))

;; Everybody is in one group at most: joining one may end a limit.
(ert-deftest bl-joining-a-group-says-whom-it-limits-or-frees ()
  (bl-with t
    (bl-groups '(:name "api" :only t :members ["me/claude" "sam/rev"]) '(:name "off" :only :json-false :members ["mira"]))
    (let (said)
      (cl-letf (((symbol-function 'message) (lambda (f &rest args) (unless (member f '(nil "")) (setq said (apply #'format f args))))))
        (cl-flet ((says (who answer) (setq said nil) (gossip-blobs--choose who) (bl-answering answer (ut-type "g")) said))
          (should (equal (says '("me/claude" "sam") "friends") "claude can talk to everyone again"))
          (should (equal (says '("me/claude" "sam") "OFF") "claude can talk to everyone again"))
          (should (equal (says '("me/bot" "mira") "api") "bot now talks only to others in api, and to you"))
          (should (equal (says '("sam" "me/bot") "off") nil))
          (should (equal (says '("me/claude") "Take claude out") "claude left api, and can talk to everyone again"))
          (should (equal (says '("me/claude") "Break up") "api is broken up; its agents can talk to everyone again")))))))

;; `n' people who are online.
(defun bl-crowd (n)
  (cl-loop for i below n collect (ut-person (format "c%02d" i) :ts (- ut-now 50))))

;; There is room for about twenty.
(ert-deftest bl-who-is-chosen-or-talks-has-a-place-among-many ()
  (bl-with t
    (let ((sam (ut-person "sam" :online nil))
          (rev (list :id "sam/rev" :name "sam/rev" :kind "agent" :online t :unread 0)))
      (apply #'ut-people sam (bl-crowd 5))
      (gossip-blobs--draw)
      (gossip-blobs--choose '("sam" "c01"))
      (apply #'ut-people sam rev (ut-person "me/claude") (bl-crowd 40))
      (gossip-blobs--draw)
      (should (equal (gossip-tank--chosen gossip-blobs--tank) '("sam" "c01")))
      (should-not (gossip-tank--find gossip-blobs--tank "sam/rev"))
      (ut-note 'msg/received :id "1" :key "1" :from "sam/rev" :from-name "sam/rev" :to "me/claude" :to-name "claude"
               :kind "chat" :body "ready?" :ts bl-now)
      (gossip-blobs--draw)
      (should (equal (gossip-tank--with gossip-blobs--tank "sam/rev" bl-now) '("me/claude"))))))

;; A contact can send as much as they like, and a thousand agents.
(ert-deftest bl-neither-long-messages-nor-many-people-slow-it-down ()
  (cl-flet ((takes (times f) (let ((start (current-time)))
                               (dotimes (_ times) (funcall f))
                               (string-to-number (format-time-string "%s.%3N" (time-subtract nil start) t)))))
    (bl-with t
      (dolist (key '("a" "b" "c"))
        (ut-note 'msg/received :id key :key key :from "mira" :from-name "mira" :to "me" :to-name "You"
                 :kind "chat" :body (apply #'concat (make-list 200000 "long ")) :ts bl-now))
      (should (< (takes 5 (lambda () (bl-go 0.05))) 0.8)))
    (bl-with nil
      (apply #'ut-people (bl-crowd 400))
      (gossip-blobs--draw)
      (should (< (takes 1 (lambda ()
                            (ut-note 'msg/received :id "1" :key "1" :from "c01" :from-name "c01" :to "me" :to-name "You" :kind "chat" :body "hi" :ts bl-now)
                            (gossip-blobs--draw)))
                 0.5)))))

;; Emacs before 31 calls these with another buffer current.
(ert-deftest bl-its-window-may-change-while-another-is-current ()
  (bl-with t
    (let ((page (current-buffer)) (hooks (list window-size-change-functions window-buffer-change-functions)))
      (setq gossip-blobs--timer nil gossip-blobs--wait 0)
      (with-temp-buffer
        (dolist (hook hooks)
          (dolist (f hook) (unless (eq f t) (funcall f (get-buffer-window page)))))
        (should-not (local-variable-p 'gossip-blobs--timer)))
      (should gossip-blobs--timer)
      (cancel-timer (car gossip-blobs--timer)))))

(ert-deftest bl-colours-are-for-all-who-are-chosen-and-labels-for-one ()
  (bl-with t
    (gossip-blobs--choose '("me/claude" "sam"))
    (bl-answering "pink" (ut-type "c"))
    (should (equal (nth 1 (ut-take 'look/set)) '(:ids ["me/claude" "sam"] :colour "pink")))
    (should-error (gossip-blobs-label) :type 'user-error)
    (gossip-blobs--choose '("sam"))
    (bl-answering "Samuel" (ut-type "l"))
    (should (equal (nth 1 (ut-take 'look/set)) '(:ids ["sam"] :label "Samuel")))
    (ut-agents :label "Handbook")
    (gossip-blobs--draw)
    (bl-shows ">Handbook<")))
